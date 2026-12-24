//! 系統匣圖示的點陣圖（TrayIconFactory.cs）：固定用 App 圖示 `app.ico`，不隨整體狀態改變
//! （和 spec §12、§7.3 不同，見 docs/spec-deviations.md）。有連線問題時右下角疊加角標。
//!
//! 圖示畫成系統小圖示的大小（100% 縮放 16、125% 20、150% 24），直接取 app.ico 裡同樣大小的那一格，
//! 系統匣不必再縮放，小尺寸的字形才清楚。app.ico 沒有那個大小時取最接近的一格縮放。
//!
//! C# 版用 GDI+ 畫。這裡自己畫，常駐的程式不必為了一個 16×16 的圖載入 GDI+：取樣的位置與縮放的核照 GDI+ 的結果取，
//! 和 C# 版逐像素比對的差異寫在 tray_image/tests.rs。不做動畫（spec §12、Q21）。

use std::ptr;

use iigy_core::{CoreError, Result, tuning};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, HBITMAP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, CreateIconIndirect, DestroyIcon, GetIconInfo, HICON, ICONINFO, LR_DEFAULTCOLOR,
};

use crate::os_error;

/// 不透明的顏色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

/// 角標用的顏色，取自 Design.xaml 既有的 token（spec §16.1：不新增任何顏色）：Window Background 底，
/// Warning 色的外圈與「!」（spec §7.3）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadgePalette {
    pub background: Color,
    pub mark: Color,
}

/// 角標座標的格線邊長；畫的時候依實際大小縮放。筆畫與間距是設計選擇。
const GRID: f64 = tuning::TRAY_ICON_SIZE as f64;

/// 角標的圓心：外圈貼齊右下角。
const BADGE_CENTER: f64 = GRID - BADGE_RADIUS - BADGE_RING;
const BADGE_RADIUS: f64 = 7.0;

/// 角標外圈：在深色工作列上也看得出角標的輪廓，也和底下的圖示隔開。
/// 用和「!」相同的 Warning 色：App 圖示的外框是 Accent 青色，青色外圈會和外框黏在一起。
const BADGE_RING: f64 = 1.5;

/// 「!」的直線（上端、下端）與下方的點。含圓頭後直線佔格線 18–24、點佔 26–29，上下都離圓邊 1.5
/// （= BADGE_RADIUS 7 − 圓心離角標中心 4 − 半徑 1.5）。
/// 中間空 2 格（24–26）：畫成 16×16 時一格是半個像素，這 2 格剛好是一整列像素，
/// 直線和點才不會糊成一條；畫成 24×24 時也還有一列。
const MARK_STROKE: f64 = 3.0;
const MARK_TOP: f64 = BADGE_CENTER - 4.0;
const MARK_BOTTOM: f64 = BADGE_CENTER - 1.0;
const MARK_DOT_Y: f64 = BADGE_CENTER + 4.0;
const MARK_DOT_RADIUS: f64 = 1.5;

/// GDI+ 把寬度不超過這麼多像素的線畫成 1 像素寬：100% 縮放（16×16）時「!」的直線就是這樣（比對 C# 版的像素得到的）。
const THINNEST_STROKE: f64 = 1.5;

/// GDI+ 的 `SmoothingMode.AntiAlias`：每個像素取橫 8、直 4 個點，看有幾個在圖形裡。
const SAMPLES_X: u32 = 8;
const SAMPLES_Y: u32 = 4;
const SAMPLES: u32 = SAMPLES_X * SAMPLES_Y;

/// 一個像素：藍、綠、紅、不透明度。
pub type Pixel = [u8; CHANNELS];
const CHANNELS: usize = 4;
const ALPHA: usize = 3;
const OPAQUE: u8 = u8::MAX;

/// 畫好的正方形點陣圖：由上到下，顏色已經乘上不透明度。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayImage {
    size: usize,
    pixels: Vec<Pixel>,
}

/// 建立系統匣圖示。
///
/// `ico` 是 app.ico 的內容；`badge` 在有連線問題（未登入、全域暫停、離線、持續 5xx、API 版本錯誤，spec §7.3）時疊加角標；
/// `size` 是邊長（像素），用 [`crate::display::tray_icon_size`]。
pub fn create(ico: &[u8], badge: bool, palette: &BadgePalette, size: i32) -> Result<OwnedIcon> {
    render(ico, badge, palette, size)?.to_icon()
}

/// 畫出圖示的點陣圖（[`create`] 與測試共用）。
pub fn render(ico: &[u8], badge: bool, palette: &BadgePalette, size: i32) -> Result<TrayImage> {
    let size = checked_size(size)?;
    let frame = load_frame(ico, size)?;
    let mut image = if frame.size == size { frame } else { frame.scaled_to(size) };
    if badge {
        image.draw_badge(palette);
    }
    Ok(image)
}

/// app.ico 最大一格是 256，Windows 的小圖示也不會更大；擋掉不合理的值，不讓它要一大塊記憶體。
fn checked_size(size: i32) -> Result<usize> {
    let checked = usize::try_from(size).ok().filter(|size| (1..=LARGEST_ICON).contains(size));
    checked.ok_or_else(|| CoreError::Argument(format!("圖示的邊長不合理：{size}。")))
}

/// `ico` 裡每一格的邊長，照檔案裡的順序。
pub fn frame_sizes(ico: &[u8]) -> Result<Vec<u32>> {
    Ok(entries(ico)?.iter().map(|entry| entry.size() as u32).collect())
}

/// `ico` 的第 `index` 格，縮放成邊長 `size`；一樣大時就是原圖。提示標頭的 App 圖示用。
pub fn render_frame(ico: &[u8], index: usize, size: i32) -> Result<TrayImage> {
    let size = checked_size(size)?;
    let entries = entries(ico)?;
    let entry = entries.get(index).ok_or_else(|| CoreError::Argument(format!("App 圖示沒有第 {index} 格。")))?;
    let frame = decode_frame(entry.data, entry.size())?;
    Ok(if frame.size == size { frame } else { frame.scaled_to(size) })
}

impl TrayImage {
    pub fn size(&self) -> usize {
        self.size
    }

    pub fn pixels(&self) -> &[Pixel] {
        &self.pixels
    }

    /// 顏色乘過不透明度的點陣圖直接交給 `CreateIconIndirect`，內容和 C# 版的 `Bitmap.GetHicon` 相同。
    ///
    /// 圖示要的其實是沒乘過的顏色：用 `DrawIconEx` 畫時會再乘一次，半透明的像素（圖示的圓角與角標外緣，16×16 時共 11 個）
    /// 比原圖暗一點（2026-12-23 用 C# 版的圖示實測；工作列自己怎麼畫沒有查）。C# 版就是這樣，照搬。
    pub fn to_icon(&self) -> Result<OwnedIcon> {
        let info = top_down_bitmap(self.size);
        let mut bits = ptr::null_mut();
        // SAFETY: 結構有效；32 位元色不需要裝置內容與調色盤；沒有用共用記憶體。
        let color = unsafe { CreateDIBSection(ptr::null_mut(), &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0) };
        let color = Bitmap::new(color)?;
        // SAFETY: 系統配置的緩衝區正好是 `size` × `size` × 4 個 byte，點陣圖還在，也還沒有交給系統畫。
        unsafe { ptr::copy_nonoverlapping(self.pixels.as_ptr(), bits.cast::<Pixel>(), self.pixels.len()) };

        let mask_bits = self.mask();
        let size = self.size as i32;
        // SAFETY: 1 位元的點陣圖每列補齊到 16 位元，`mask` 就是照這個排的。
        let mask = Bitmap::new(unsafe { CreateBitmap(size, size, 1, 1, mask_bits.as_ptr().cast()) })?;

        let icon = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask.0, hbmColor: color.0 };
        // SAFETY: 兩個點陣圖都有效；系統會複製一份，之後由這裡釋放。
        OwnedIcon::new(unsafe { CreateIconIndirect(&icon) })
    }

    /// 完全透明的像素是 1；只有不支援透明度的地方會用到。
    fn mask(&self) -> Vec<u8> {
        const BITS: usize = u8::BITS as usize;
        /// `CreateBitmap` 的每一列補齊到這麼多位元。
        const ROW_BITS: usize = u16::BITS as usize;
        let stride = self.size.div_ceil(ROW_BITS) * ROW_BITS / BITS;
        let mut mask = vec![0; stride * self.size];
        for (index, pixel) in self.pixels.iter().enumerate() {
            if pixel[ALPHA] == 0 {
                let (x, y) = (index % self.size, index / self.size);
                mask[y * stride + x / BITS] |= 1 << (BITS - 1 - x % BITS);
            }
        }
        mask
    }

    /// 右下角的角標：先用 Warning 色描外圈（隔開底下的圖示），再畫深色圓與 Warning 色的「!」（直線＋點，不用文字）。
    fn draw_badge(&mut self, palette: &BadgePalette) {
        let scale = self.size as f64 / GRID;
        let stroke = MARK_STROKE * scale;
        let stroke = if stroke <= THINNEST_STROKE { 1.0 } else { stroke };
        let circle = |y: f64, radius: f64| Capsule { top: y * scale, bottom: y * scale, radius: radius * scale };

        self.fill(&circle(BADGE_CENTER, BADGE_RADIUS + BADGE_RING), palette.mark);
        self.fill(&circle(BADGE_CENTER, BADGE_RADIUS), palette.background);
        self.fill(&Capsule { top: MARK_TOP * scale, bottom: MARK_BOTTOM * scale, radius: stroke / 2.0 }, palette.mark);
        self.fill(&circle(MARK_DOT_Y, MARK_DOT_RADIUS), palette.mark);
    }

    fn fill(&mut self, shape: &Capsule, color: Color) {
        let size = self.size;
        let center = BADGE_CENTER * size as f64 / GRID;
        let source = [color.blue, color.green, color.red, OPAQUE];
        for (index, pixel) in self.pixels.iter_mut().enumerate() {
            let covered = shape.samples_in(center, index % size, index / size);
            for (value, source) in pixel.iter_mut().zip(source) {
                let mixed = u32::from(source) * covered + u32::from(*value) * (SAMPLES - covered);
                *value = ((mixed + SAMPLES / 2) / SAMPLES) as u8;
            }
        }
    }

    /// 縮放成邊長 `size`，先橫後直。
    fn scaled_to(&self, size: usize) -> Self {
        let weights = scale_weights(self.size, size);
        let horizontal = resample(&self.pixels, &weights, self.size, |line, position| line * self.size + position);
        // 橫向做完是「每列 `size` 個、共 `self.size` 列」；直向把每一行當成一條線。
        let vertical = resample(&horizontal, &weights, size, |line, position| position * size + line);

        // 直向的結果是一行一行排的，轉回一列一列。
        let pixels = (0..size * size)
            .map(|index| {
                let source = vertical[index % size * size + index / size];
                // 核有負的部分，算出來可能超出範圍；顏色乘過不透明度，不能比不透明度大。
                let alpha = source[ALPHA].round().clamp(0.0, f32::from(OPAQUE));
                source.map(|value| value.round().clamp(0.0, alpha) as u8)
            })
            .collect();
        Self { size, pixels }
    }
}

/// 上下兩端是半圓的直線，圓心的 x 是角標中心；兩端相同就是圓。
struct Capsule {
    top: f64,
    bottom: f64,
    radius: f64,
}

impl Capsule {
    /// 像素（`x`、`y`）裡有幾個取樣點在圖形內。取樣點從像素的左上角開始排，不是置中：GDI+ 就是這樣，
    /// 置中的話整個角標會偏掉一點點。
    fn samples_in(&self, center: f64, x: usize, y: usize) -> u32 {
        let inside = |index: u32| {
            let sample_x = x as f64 + f64::from(index % SAMPLES_X) / f64::from(SAMPLES_X);
            let sample_y = y as f64 + f64::from(index / SAMPLES_X) / f64::from(SAMPLES_Y);
            let dx = sample_x - center;
            let dy = sample_y - sample_y.clamp(self.top, self.bottom);
            dx * dx + dy * dy <= self.radius * self.radius
        };
        (0..SAMPLES).filter(|index| inside(*index)).count() as u32
    }
}

/// GDI+ 的 `HighQualityBicubic` 的核：三次卷積的參數，以及比標準的核寬多少。沒有公開的規格，
/// 是用 C# 版 17～40 像素的結果找出來最接近的值。
const CUBIC: f64 = -0.65;
const KERNEL_WIDENING: f64 = 1.14;

/// 三次卷積核在每個方向的寬度。
const KERNEL_RADIUS: f64 = 2.0;

/// 三次卷積（Keys 1981）。
fn cubic(distance: f64) -> f64 {
    let x = distance.abs();
    if x < 1.0 {
        ((CUBIC + 2.0) * x - (CUBIC + 3.0)) * x * x + 1.0
    } else if x < KERNEL_RADIUS {
        ((CUBIC * x - 5.0 * CUBIC) * x + 8.0 * CUBIC) * x - 4.0 * CUBIC
    } else {
        0.0
    }
}

/// 結果的每個像素要用哪些來源像素、各佔多少。
fn scale_weights(from: usize, to: usize) -> Vec<Vec<(usize, f32)>> {
    let ratio = from as f64 / to as f64;
    // 縮小時核跟著變寬，每個來源像素才都用得到。
    let width = ratio.max(1.0) * KERNEL_WIDENING;
    let last = from as i64 - 1;
    (0..to)
        .map(|index| {
            let center = (index as f64 + 0.5) * ratio - 0.5;
            let first_used = (center - KERNEL_RADIUS * width).ceil() as i64;
            let last_used = (center + KERNEL_RADIUS * width).floor() as i64;
            let raw: Vec<(usize, f64)> = (first_used..=last_used)
                .map(|source| {
                    // 邊緣外面用鏡像的像素（C# 的 WrapMode.TileFlipXY），不然最外一圈會和圖外的透明混成半透明。
                    let mirrored = if source < 0 {
                        -1 - source
                    } else if source > last {
                        2 * last + 1 - source
                    } else {
                        source
                    };
                    (mirrored.clamp(0, last) as usize, cubic((source as f64 - center) / width))
                })
                .collect();
            let total: f64 = raw.iter().map(|(_, weight)| weight).sum();
            raw.into_iter().map(|(source, weight)| (source, (weight / total) as f32)).collect()
        })
        .collect()
}

/// 對 `lines` 條線各做一次加權平均。`pixel_at(line, position)` 是來源像素的位置；結果依線排列。
fn resample<T: Copy + Into<f32>>(
    source: &[[T; CHANNELS]],
    weights: &[Vec<(usize, f32)>],
    lines: usize,
    pixel_at: impl Fn(usize, usize) -> usize,
) -> Vec<[f32; CHANNELS]> {
    let mut result = Vec::with_capacity(lines * weights.len());
    for line in 0..lines {
        for weights in weights {
            let mut sum = [0.0; CHANNELS];
            for (position, weight) in weights {
                for (sum, value) in sum.iter_mut().zip(source[pixel_at(line, *position)]) {
                    *sum += value.into() * weight;
                }
            }
            result.push(sum);
        }
    }
    result
}
/// ICO 檔（<https://learn.microsoft.com/previous-versions/ms997538(v=msdn.10)>）：檔頭 6 個 byte，之後每一格 16 個 byte 的目錄。
const ICO_HEADER_LENGTH: usize = 6;
const ICO_ENTRY_LENGTH: usize = 16;
const ICO_TYPE_ICON: u16 = 1;

/// 目錄裡的邊長只有一個 byte，256 寫成 0。
const LARGEST_ICON: usize = 256;

/// `CreateIconFromResourceEx` 的版本參數只能是這個值（Windows 3.x 格式）。
const ICON_RESOURCE_VERSION: u32 = 0x0003_0000;

/// 目錄的一格。
struct IcoEntry<'a> {
    /// 目錄裡寫的邊長，256 是 0。
    stored_size: usize,
    data: &'a [u8],
}

impl IcoEntry<'_> {
    fn size(&self) -> usize {
        if self.stored_size == 0 { LARGEST_ICON } else { self.stored_size }
    }
}

fn entries(ico: &[u8]) -> Result<Vec<IcoEntry<'_>>> {
    parse_ico(ico).ok_or_else(|| CoreError::Data("App 圖示不是正確的 ICO 檔。".to_owned()))
}

/// app.ico 裡最接近 `size` 的一格。
fn load_frame(ico: &[u8], size: usize) -> Result<TrayImage> {
    let entries = entries(ico)?;
    // 同 .NET 的 `Icon(stream, size, size)`：大小相差最少的，一樣近時用排在前面的。
    // 256 在目錄裡是 0，.NET 就拿 0 去比，所以很大的尺寸會選到 128 那一格；照搬。
    let best = entries
        .into_iter()
        .min_by_key(|entry| entry.stored_size.abs_diff(size))
        .ok_or_else(|| CoreError::Data("App 圖示裡沒有圖。".to_owned()))?;
    decode_frame(best.data, best.size())
}

/// 格式不對，或目錄指到檔案外面時是 `None`。
fn parse_ico(ico: &[u8]) -> Option<Vec<IcoEntry<'_>>> {
    let word = |at: usize| Some(u16::from_le_bytes(*ico.get(at..)?.first_chunk()?));
    let double_word = |at: usize| Some(u32::from_le_bytes(*ico.get(at..)?.first_chunk()?) as usize);
    if word(0)? != 0 || word(2)? != ICO_TYPE_ICON {
        return None;
    }
    (0..usize::from(word(4)?))
        .map(|index| {
            let entry = ICO_HEADER_LENGTH + index * ICO_ENTRY_LENGTH;
            let length = double_word(entry + 8)?;
            let offset = double_word(entry + 12)?;
            let data = ico.get(offset..offset.checked_add(length)?)?;
            Some(IcoEntry { stored_size: usize::from(*ico.get(entry)?), data })
        })
        .collect()
}

/// 一格的內容是 PNG（或 BMP），由系統解碼成圖示再把像素讀回來，不必自己帶解碼器。
fn decode_frame(data: &[u8], size: usize) -> Result<TrayImage> {
    let length = size as i32;
    // SAFETY: 指標與長度來自同一個 slice；大小就是這一格的大小，不縮放。
    let icon = OwnedIcon::new(unsafe {
        CreateIconFromResourceEx(
            data.as_ptr(),
            data.len() as u32,
            1,
            ICON_RESOURCE_VERSION,
            length,
            length,
            LR_DEFAULTCOLOR,
        )
    })?;
    let mut info = ICONINFO::default();
    // SAFETY: 圖示有效，指標指向有效的區域變數。
    if unsafe { GetIconInfo(icon.handle(), &mut info) } == 0 {
        return Err(os_error::last());
    }
    // 兩個都是系統複製給呼叫端的，要自己釋放。
    let _mask = Bitmap::new(info.hbmMask);
    let color = Bitmap::new(info.hbmColor)?;

    // 讀回來的是檔案裡原本的顏色，沒有乘過不透明度。
    let mut pixels = read_pixels(&color, size)?;
    for pixel in &mut pixels {
        let alpha = u32::from(pixel[ALPHA]);
        for value in &mut pixel[..ALPHA] {
            *value = ((u32::from(*value) * alpha + u32::from(OPAQUE) / 2) / u32::from(OPAQUE)) as u8;
        }
    }
    Ok(TrayImage { size, pixels })
}

/// 由上到下。
fn read_pixels(bitmap: &Bitmap, size: usize) -> Result<Vec<Pixel>> {
    let mut pixels = vec![[0; CHANNELS]; size * size];
    let mut layout = top_down_bitmap(size);
    // SAFETY: null 表示和螢幕相容的裝置內容，用完就刪；緩衝區正好放得下 `size` 列 32 位元的像素。
    let lines = unsafe {
        let context = CreateCompatibleDC(ptr::null_mut());
        let lines =
            GetDIBits(context, bitmap.0, 0, size as u32, pixels.as_mut_ptr().cast(), &mut layout, DIB_RGB_COLORS);
        DeleteDC(context);
        lines
    };
    if lines != size as i32 {
        return Err(CoreError::InvalidOperation("讀不到 App 圖示的像素。".to_owned()));
    }
    Ok(pixels)
}

fn top_down_bitmap(size: usize) -> BITMAPINFO {
    let length = size as i32;
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: length,
            // 負的表示由上到下。
            biHeight: -length,
            biPlanes: 1,
            biBitCount: (CHANNELS * u8::BITS as usize) as u16,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// 點陣圖，丟掉時釋放。
struct Bitmap(HBITMAP);

impl Bitmap {
    /// 接手剛建立的點陣圖；null 表示建立失敗。
    fn new(bitmap: HBITMAP) -> Result<Self> {
        if bitmap.is_null() { Err(os_error::last()) } else { Ok(Self(bitmap)) }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: 由這裡擁有，只釋放這一次。
        unsafe { DeleteObject(self.0) };
    }
}

/// 圖示，丟掉時用 `DestroyIcon` 釋放，不然會漏 GDI 物件（同 SAM）。
#[derive(Debug)]
pub struct OwnedIcon(HICON);

impl OwnedIcon {
    /// 接手剛建立的圖示；null 表示建立失敗。
    fn new(icon: HICON) -> Result<Self> {
        if icon.is_null() { Err(os_error::last()) } else { Ok(Self(icon)) }
    }

    /// 給系統函式用；這個物件丟掉之後就無效。
    pub fn handle(&self) -> HICON {
        self.0
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        // SAFETY: 由這裡擁有，只釋放這一次；不是共用的圖示（LR_SHARED）。
        unsafe { DestroyIcon(self.0) };
    }
}

#[cfg(test)]
mod tests;
