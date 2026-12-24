use super::*;

const ICO: &[u8] = include_bytes!("../../../../../src/IsItGreenYet.App/Assets/app.ico");
const PALETTE: BadgePalette = BadgePalette {
    background: Color { red: 0x12, green: 0x17, blue: 0x1C },
    mark: Color { red: 0xF3, green: 0xC9, blue: 0x69 },
};

/// C# 版 `TrayIconFactory.Create` 產生的圖示，用 GetIconInfo／GetDIBits 讀回來的像素（藍、綠、紅、不透明度，由上到下），
/// 依 [`GOLDEN_SIZES`] 的順序、每個大小先沒有角標再有角標，接在一起。顏色與這裡的 `PALETTE` 相同。
const GOLDEN: &[u8] = include_bytes!("../../tests/golden/tray_image.bgra");

/// 前七個是 app.ico 裡有的大小（100%～300% 縮放），後兩個要縮放。
const GOLDEN_SIZES: [usize; 9] = [16, 20, 24, 28, 32, 40, 48, 18, 30];

/// 每個顏色值（0～255）可以差多少。2026-12-23 用 16～64 的每個大小比對的結果：
/// 有剛好大小的一格時沒有角標的部分最多差 1（乘不透明度時的捨入）；要縮放時最多差 22（18×18，只有圖示邊緣的幾個像素）；
/// 角標的邊緣最多差 71（39×39），GDI+ 把圓拆成折線，這裡用真的圓。下面幾個大小沒有那麼多。
const EXACT_TOLERANCE: u8 = 1;
const SCALED_TOLERANCE: u8 = 22;
const BADGE_TOLERANCE: u8 = 50;

/// 角標邊緣差超過這麼多的像素很少：只比最大值的話，整個角標歪掉也可能不會發現。
const VISIBLE_DIFFERENCE: u8 = 8;
const MOST_VISIBLY_DIFFERENT: f64 = 0.06;

#[test]
fn 和csharp版的圖示像素相同() {
    let mut golden = GOLDEN;
    for size in GOLDEN_SIZES {
        for badge in [false, true] {
            let expected;
            (expected, golden) = golden.split_at(size * size * CHANNELS);
            let image = render(ICO, badge, &PALETTE, size as i32).unwrap();
            let differences: Vec<u8> =
                image.pixels.as_flattened().iter().zip(expected).map(|(a, b)| a.abs_diff(*b)).collect();
            let worst = *differences.iter().max().unwrap();
            let visible = differences.iter().filter(|difference| **difference > VISIBLE_DIFFERENCE).count();
            let tolerance = match (badge, size) {
                (true, _) => BADGE_TOLERANCE,
                (false, 18 | 30) => SCALED_TOLERANCE,
                (false, _) => EXACT_TOLERANCE,
            };
            let share = visible as f64 / differences.len() as f64;
            assert!(worst <= tolerance, "{size} 角標 {badge}：最多差 {worst}");
            assert!(share <= MOST_VISIBLY_DIFFERENT, "{size} 角標 {badge}：{visible} 個值差很多");
        }
    }
    assert!(golden.is_empty());
}

/// 提示標頭的圖示：照位置取一格，大小剛好時是原圖，不一樣時縮放。
#[test]
fn 取指定的那一格() {
    let sizes = frame_sizes(ICO).unwrap();
    // 100%～300% 縮放都有剛好的一格；256 在檔案裡寫成 0。
    assert!([16, 20, 24, 28, 32, 40, 48, 256].iter().all(|size| sizes.contains(size)), "{sizes:?}");
    for (index, size) in sizes.iter().enumerate().filter(|(_, size)| **size <= 48) {
        let size = *size as i32;
        assert_eq!(render_frame(ICO, index, size).unwrap(), render(ICO, false, &PALETTE, size).unwrap(), "{size}");
    }
    let largest = sizes.iter().position(|size| *size == 256).unwrap();
    assert_eq!(render_frame(ICO, largest, 256).unwrap().size(), 256);
    let shrunk = render_frame(ICO, largest, 18).unwrap();
    assert_eq!((shrunk.size(), shrunk.pixels().len()), (18, 18 * 18));

    assert!(render_frame(ICO, sizes.len(), 16).is_err(), "沒有這一格");
    assert!(render_frame(ICO, 0, 0).is_err() && render_frame(ICO, 0, 257).is_err());
    assert!(frame_sizes(b"not an icon").is_err());
}

#[test]
fn 圖示的內容就是點陣圖() {
    for size in [1, 15, 16, 17, 32, 33, 256] {
        let image = render(ICO, true, &PALETTE, size).unwrap();
        let icon = image.to_icon().unwrap();
        let mut info = ICONINFO::default();
        // SAFETY: 圖示有效，指標指向有效的區域變數。
        assert_ne!(unsafe { GetIconInfo(icon.handle(), &mut info) }, 0);
        let (color, mask) = (Bitmap::new(info.hbmColor).unwrap(), Bitmap::new(info.hbmMask).unwrap());
        assert_eq!(read_pixels(&color, image.size).unwrap(), image.pixels, "{size}");
        // 遮罩讀成 32 位元色：完全透明的是白色，其他是黑色。
        let mask = read_pixels(&mask, image.size).unwrap();
        for (mask, pixel) in mask.iter().zip(&image.pixels) {
            assert_eq!(mask[0] == OPAQUE, pixel[ALPHA] == 0, "{size}");
        }
    }
}

/// 縮放的核有負的部分：半透明的白色旁邊是不透明的黑色時，算出來的顏色會比不透明度大。
#[test]
fn 縮放後的顏色不會比不透明度大() {
    const WHITE: Pixel = [100; CHANNELS];
    const BLACK: Pixel = [0, 0, 0, OPAQUE];
    let pixels = (0..16).map(|index| if index % 4 < 2 { WHITE } else { BLACK }).collect();
    let image = TrayImage { size: 4, pixels }.scaled_to(9);
    assert_eq!((image.size, image.pixels.len()), (9, 81));
    for pixel in &image.pixels {
        assert!(pixel[..ALPHA].iter().all(|value| *value <= pixel[ALPHA]), "{pixel:?}");
    }
    // 靠近交界的白色確實被壓低過，不然這個測試沒有意義。
    assert!(image.pixels.iter().any(|pixel| pixel[0] == pixel[ALPHA] && pixel[0] < 100), "{:?}", &image.pixels[..9]);
}

#[test]
fn 真的圖示縮放後顏色也不會比不透明度大() {
    for size in [17, 18, 19, 21, 50, 100, 255] {
        let image = render(ICO, false, &PALETTE, size).unwrap();
        for pixel in &image.pixels {
            assert!(pixel[..ALPHA].iter().all(|value| *value <= pixel[ALPHA]), "{size}: {pixel:?}");
        }
    }
}

#[test]
fn 不合理的大小回錯誤() {
    for size in [i32::MIN, -1, 0, 257, i32::MAX] {
        assert!(matches!(render(ICO, true, &PALETTE, size), Err(CoreError::Argument(_))), "{size}");
    }
}

#[test]
fn 壞掉的檔案回錯誤() {
    let is_data_error = |ico: &[u8]| matches!(render(ico, false, &PALETTE, 16), Err(CoreError::Data(_)));
    // 檔頭、目錄、圖的內容各切在一半。
    for length in [0, 1, 5, 6, 7, 21, 22, 100, ICO.len() - 1] {
        assert!(is_data_error(&ICO[..length]), "{length}");
    }
    let mut cursor = ICO.to_vec();
    cursor[2] = 2;
    assert!(is_data_error(&cursor), "游標檔");
    assert!(is_data_error(&[0, 0, 1, 0, 0, 0]), "沒有圖");
    let mut far = ICO.to_vec();
    far[ICO_HEADER_LENGTH + 8..ICO_HEADER_LENGTH + 16].fill(0xFF);
    assert!(is_data_error(&far), "指到檔案外面");

    // 目錄正確、圖的內容不是圖：由系統判斷，只要求是錯誤。
    let mut garbage = ICO.to_vec();
    garbage[ICO_HEADER_LENGTH + ICO_ENTRY_LENGTH * 14..].fill(0xAB);
    assert!(render(&garbage, false, &PALETTE, 16).is_err());
}

#[test]
fn 選大小最接近的一格() {
    let entries = parse_ico(ICO).unwrap();
    let sizes: Vec<usize> = entries.iter().map(|entry| entry.stored_size).collect();
    assert_eq!(sizes, [16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 128, 0]);
    // 一樣近時用排在前面（比較小）的；256 那一格在目錄裡是 0，選不到（同 .NET）。
    for (wanted, chosen) in [(1, 0), (15, 16), (16, 16), (18, 16), (19, 20), (44, 40), (45, 48), (104, 80), (256, 128)]
    {
        let frame = load_frame(ICO, wanted).unwrap();
        assert_eq!(frame.size, if chosen == 0 { LARGEST_ICON } else { chosen }, "{wanted}");
    }
}
