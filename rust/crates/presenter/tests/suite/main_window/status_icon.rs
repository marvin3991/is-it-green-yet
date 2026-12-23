use iigy_core::models::{DisplayState, RunCategory, RunState};
use iigy_presenter::run_row_view_model::status_icon::{StatusGlyph, StatusIconView, StatusRing, StatusTone};

fn icon(display: DisplayState, category: RunCategory) -> StatusIconView {
    StatusIconView::of(&RunState { display, category, label: "x".into(), raw_value: None })
}

/// spec §7.1、§16.2。
#[test]
fn 每一種狀態的形狀與語氣() {
    use {DisplayState as D, RunCategory as C, StatusGlyph as G, StatusTone as T};
    for (display, category, glyph, tone, filled) in [
        (D::Queued, C::Pending, Some(G::CenterDot), T::Warning, false),
        (D::InProgress, C::Pending, None, T::Warning, false),
        (D::Waiting, C::Waiting, Some(G::ClockHands), T::Warning, false),
        (D::Success, C::Success, Some(G::Check), T::Success, true),
        (D::Failure, C::Failure, Some(G::Cross), T::Failure, true),
        (D::Cancelled, C::Gray, Some(G::Slash), T::Muted, false),
        (D::Skipped, C::Gray, Some(G::Dash), T::Muted, false),
        // 還沒完成的未知狀態是 Warning，完成後的未知是灰色。
        (D::Unknown, C::Pending, Some(G::Question), T::Warning, false),
        (D::Unknown, C::Gray, Some(G::Question), T::Muted, false),
    ] {
        let icon = icon(display, category);
        assert_eq!((icon.glyph, icon.tone, icon.filled), (glyph, tone, filled), "{display:?} {category:?}");
        let ring = if display == D::InProgress { StatusRing::Arc } else { StatusRing::Circle };
        assert_eq!(icon.ring, ring, "{display:?}");
    }
}

#[test]
fn 只有畫面上的進行中圖示會旋轉而且動畫要開著() {
    let running = icon(DisplayState::InProgress, RunCategory::Pending);
    assert!(running.should_spin(true, true));
    assert!(!running.should_spin(false, true));
    assert!(!running.should_spin(true, false));
    assert!(!icon(DisplayState::Queued, RunCategory::Pending).should_spin(true, true));
}
