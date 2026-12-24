//! 轉出去的 swash 真的開著提示：14 px 的 Consolas，「H」的橫線都要剛好落在像素的邊緣。

use std::path::PathBuf;

use swash::FontRef;
use swash::scale::ScaleContext;

const SIZE: f32 = 14.0;

fn font_file() -> Option<Vec<u8>> {
    let windows = PathBuf::from(std::env::var_os("SystemRoot")?);
    std::fs::read(windows.join("Fonts").join("consola.ttf")).ok()
}

fn heights_of_h(font: FontRef, context: &mut ScaleContext, with_id: bool) -> Vec<f32> {
    let builder = if with_id { context.builder_with_id(font, [1, 2]) } else { context.builder(font) };
    let mut scaler = builder.size(SIZE).build();
    let outline = scaler.scale_outline(font.charmap().map('H')).expect("an outline");
    outline.points().iter().map(|point| point.y).collect()
}

#[test]
fn 橫線落在像素邊緣() {
    let Some(file) = font_file() else {
        println!("這台電腦沒有 Consolas，跳過");
        return;
    };
    let font = FontRef::from_index(&file, 0).unwrap();
    let mut context = ScaleContext::new();
    for with_id in [false, true] {
        let heights = heights_of_h(font, &mut context, with_id);
        // 沒有提示時，大寫字母高 8.93 px，上緣會落在兩個像素中間。
        assert!(heights.iter().any(|height| *height > SIZE / 2.0), "{heights:?}");
        assert!(heights.iter().all(|height| height.fract() == 0.0), "{heights:?}");
    }
}
