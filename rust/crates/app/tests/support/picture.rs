//! 把視窗畫成圖：存檔給人看，或讀某一點的顏色。

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

use slint::ComponentHandle;

pub type Rgb = [u8; 3];

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pixels: Vec<Rgb>,
}

impl Picture {
    /// 視窗現在的樣子；沒有畫到的地方是透明，當成黑色。
    pub fn of(window: &impl ComponentHandle) -> Self {
        let shot = window.window().take_snapshot().expect("a software renderer");
        let pixels = shot.as_slice().iter().map(|pixel| [pixel.r, pixel.g, pixel.b]).collect();
        Self { width: shot.width(), height: shot.height(), pixels }
    }

    pub fn at(&self, x: u32, y: u32) -> Rgb {
        assert!(x < self.width && y < self.height, "({x}, {y}) is outside {}x{}", self.width, self.height);
        self.pixels[(y * self.width + x) as usize]
    }

    /// 這個範圍裡的每一點。
    pub fn area(&self, x: u32, y: u32, width: u32, height: u32) -> impl Iterator<Item = Rgb> {
        (y..y + height).flat_map(move |y| (x..x + width).map(move |x| self.at(x, y)))
    }

    /// 讀 PNG（RGB 或 RGBA，每個顏色 8 位元）；透明的地方當成黑色。
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let mut reader = png::Decoder::new(BufReader::new(File::open(path)?)).read_info()?;
        let mut data = vec![0; reader.output_buffer_size().expect("a small picture")];
        let info = reader.next_frame(&mut data)?;
        let pixels = match info.color_type {
            png::ColorType::Rgb => data.as_chunks::<3>().0.to_vec(),
            png::ColorType::Rgba => {
                let blend = |[red, green, blue, alpha]: &[u8; 4]| {
                    [*red, *green, *blue].map(|value| (u16::from(value) * u16::from(*alpha) / 255) as u8)
                };
                data.as_chunks::<4>().0.iter().map(blend).collect()
            }
            other => panic!("{}: {other:?}", path.display()),
        };
        Ok(Self { width: info.width, height: info.height, pixels })
    }

    /// 剪下一塊；超出範圍的地方是黑色。
    pub fn crop(&self, x: i32, y: i32, width: u32, height: u32) -> Self {
        let inside = |x: i32, y: i32| {
            let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
            (x < self.width && y < self.height).then(|| self.at(x, y))
        };
        let pixels = (0..height as i32)
            .flat_map(|row| (0..width as i32).map(move |column| (x + column, y + row)))
            .map(|(x, y)| inside(x, y).unwrap_or_default())
            .collect();
        Self { width, height, pixels }
    }

    /// 從左到右接起來，上緣對齊。
    pub fn beside(&self, other: &Self) -> Self {
        let height = self.height.max(other.height);
        let pixel = |picture: &Self, x: u32, y: u32| if y < picture.height { picture.at(x, y) } else { [0; 3] };
        let pixels = (0..height)
            .flat_map(|y| {
                let left = (0..self.width).map(move |x| pixel(self, x, y));
                left.chain((0..other.width).map(move |x| pixel(other, x, y)))
            })
            .collect();
        Self { width: self.width + other.width, height, pixels }
    }

    /// 自己在上面、`other` 在下面的一張圖，給人比較用。
    pub fn above(&self, other: &Self) -> Self {
        let width = self.width.max(other.width);
        let line = |picture: &Self, y: u32| {
            (0..width).map(|x| if x < picture.width { picture.at(x, y) } else { [0; 3] }).collect::<Vec<_>>()
        };
        let pixels = (0..self.height)
            .flat_map(|y| line(self, y))
            .chain((0..other.height).flat_map(|y| line(other, y)))
            .collect();
        Self { width, height: self.height + other.height, pixels }
    }

    /// 看得出不同的像素占多少（百分比）：任何一個顏色差超過四分之一。字的邊緣永遠會有一些。
    pub fn difference(&self, other: &Self) -> f64 {
        const VISIBLE: u8 = 64;
        let differs = |(a, b): &(&Rgb, &Rgb)| a.iter().zip(b.iter()).any(|(a, b)| a.abs_diff(*b) > VISIBLE);
        let count = self.pixels.iter().zip(&other.pixels).filter(differs).count();
        100.0 * count as f64 / self.pixels.len() as f64
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), self.width, self.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = self.pixels.iter().flatten().copied().collect();
        Ok(encoder.write_header()?.write_image_data(&data)?)
    }
}

/// 亮度（0 到 255），ITU-R BT.601 的權重。
pub fn luminance([red, green, blue]: Rgb) -> f64 {
    0.299 * f64::from(red) + 0.587 * f64::from(green) + 0.114 * f64::from(blue)
}
