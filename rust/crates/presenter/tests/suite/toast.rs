//! ToastWindow.xaml.cs（C# 版沒有測試）；spec §9.4、§10.7。一連串操作另外和 C# 版逐步比對（`golden_toast`）。

use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::engine::EngineCommand;
use iigy_core::notifications::{ToastContent, ToastLine, ToastTone};
use iigy_core::time::TimeSpan;
use iigy_core::uri::Uri;
use iigy_presenter::toast::{ToastEffect, ToastWindow, header_icon_frame, toast_position};
use iigy_presenter::window_placement::PixelRect;
use iigy_test_support::ManualClock;

use crate::fake_host::FakeHost;
use crate::snapshots::updated_at;

/// 一個操作之後：要 App 做的事，以及提示是不是因此關掉、通知了引擎。
type Outcome = (Option<ToastEffect>, bool);

const NOTHING: Outcome = (None, false);
const DISMISSED: Outcome = (None, true);

fn run_url(id: i64) -> Uri {
    Uri::parse(&format!("https://github.com/octo-org/sample-app/actions/runs/{id}")).unwrap()
}

fn line(text: &str, url: Option<Uri>) -> ToastLine {
    ToastLine { text: text.to_owned(), url, tone: ToastTone::Failure }
}

fn single(seconds: i64) -> ToastContent {
    ToastContent {
        title: "失敗：octo-org/sample-app · CI #128".to_owned(),
        lines: vec![line("修正登入 · main · by octocat", Some(run_url(1)))],
        more_text: None,
        tone: ToastTone::Failure,
        duration: TimeSpan::from_secs(seconds),
        open_url: Some(run_url(1)),
    }
}

fn summary(seconds: i64) -> ToastContent {
    ToastContent {
        title: "7 筆執行有變化（7 失敗）".to_owned(),
        lines: (1..=5).map(|id| line(&format!("第 {id} 筆"), Some(run_url(id)))).collect(),
        more_text: Some("還有 2 筆".to_owned()),
        tone: ToastTone::Failure,
        duration: TimeSpan::from_secs(seconds),
        open_url: None,
    }
}

struct Harness {
    toast: ToastWindow,
    clock: Arc<ManualClock>,
    host: FakeHost,
}

impl Harness {
    fn new() -> Self {
        let clock = ManualClock::new(updated_at());
        Self { toast: ToastWindow::new(clock.clone()), host: FakeHost::new(&clock), clock }
    }

    fn showing(content: ToastContent) -> Self {
        let mut h = Self::new();
        h.toast.present(content);
        h
    }

    /// 關掉的提示一定剛好通知引擎一次（spec §9.4），沒關掉就不通知。
    #[track_caller]
    fn outcome(&self, was_visible: bool, effect: Option<ToastEffect>) -> Outcome {
        let dismissed = was_visible && !self.toast.is_visible();
        let expected: &[EngineCommand] = if dismissed { &[EngineCommand::ToastDismissed] } else { &[] };
        assert_eq!(self.host.take_posted(), expected);
        (effect, dismissed)
    }

    #[track_caller]
    fn tick(&mut self) -> Outcome {
        let was_visible = self.toast.is_visible();
        self.toast.tick(&self.host);
        self.outcome(was_visible, None)
    }

    /// 經過這麼久，計時器到了就觸發。
    #[track_caller]
    fn after(&mut self, seconds: f64) -> Outcome {
        self.clock.advance(TimeSpan::from_secs_f64(seconds));
        self.tick()
    }

    #[track_caller]
    fn click_blank(&mut self) -> Outcome {
        self.toast.frame_pressed();
        self.release()
    }

    #[track_caller]
    fn release(&mut self) -> Outcome {
        let was_visible = self.toast.is_visible();
        let effect = self.toast.frame_released(&self.host);
        self.outcome(was_visible, effect)
    }

    #[track_caller]
    fn click_line(&mut self, index: usize) -> Outcome {
        let was_visible = self.toast.is_visible();
        let effect = self.toast.line_clicked(&self.host, index);
        self.outcome(was_visible, effect)
    }

    #[track_caller]
    fn close(&mut self) -> Outcome {
        let was_visible = self.toast.is_visible();
        self.toast.close_clicked(&self.host);
        self.outcome(was_visible, None)
    }

    #[track_caller]
    fn opened(&mut self, result: Result<(), CoreError>) -> Outcome {
        let was_visible = self.toast.is_visible();
        self.toast.finish_open_link(&self.host, result);
        self.outcome(was_visible, None)
    }

    fn log(&self) -> String {
        self.host.error_log_text()
    }
}

fn open(url: Uri) -> Outcome {
    (Some(ToastEffect::OpenLink(url)), false)
}

#[test]
fn 顯示的內容() {
    let h = Harness::showing(summary(12));

    let view = h.toast.view().unwrap();
    assert_eq!((view.app_name, view.app_icon_name, view.close_text), ("IsItGreenYet", "IsItGreenYet 圖示", "關閉"));
    assert_eq!(view.title, "7 筆執行有變化（7 失敗）");
    assert_eq!(view.lines, ["第 1 筆", "第 2 筆", "第 3 筆", "第 4 筆", "第 5 筆"]);
    assert_eq!(view.more_text.as_deref(), Some("還有 2 筆"));
    assert_eq!(view.tone, ToastTone::Failure);
}

#[test]
fn 沒有內容時是隱藏的_空的更多行不顯示() {
    let mut h = Harness::new();
    assert_eq!((h.toast.view(), h.toast.next_tick()), (None, None));

    h.toast.present(ToastContent { more_text: Some(String::new()), ..single(5) });
    assert_eq!(h.toast.view().unwrap().more_text, None);
}

#[test]
fn 時間到就關掉() {
    let mut h = Harness::showing(single(12));
    assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_secs(12)));

    // 計時器提早觸發時不關，再等剩下的時間。
    assert_eq!(h.after(11.9), NOTHING);
    assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_millis(100)));

    assert_eq!(h.after(0.1), DISMISSED);
    assert_eq!((h.toast.view(), h.toast.next_tick()), (None, None));
    // 隱藏中不會再關一次。
    assert_eq!(h.tick(), NOTHING);
    assert_eq!(h.close(), NOTHING);
}

#[test]
fn 停留時間限制在合理範圍() {
    for (seconds, expected) in [(0, 2), (-5, 2), (2, 2), (120, 120), (9999, 120)] {
        let h = Harness::showing(single(seconds));
        assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_secs(expected)), "{seconds}");
    }
}

#[test]
fn 滑鼠停在提示上時暫停_移開後繼續剩下的時間() {
    let mut h = Harness::showing(single(12));
    assert_eq!(h.after(4.0), NOTHING);

    h.toast.pointer_entered();
    assert_eq!(h.toast.next_tick(), None);
    assert_eq!(h.after(3600.0), NOTHING);
    // 重複的移進不會重算。
    h.toast.pointer_entered();

    h.toast.pointer_left();
    assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_secs(8)));
    // 重複的移開不會重新計時。
    assert_eq!(h.after(3.0), NOTHING);
    h.toast.pointer_left();
    assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_secs(5)));
    assert_eq!(h.after(5.0), DISMISSED);
}

#[test]
fn 移進時時間已經用完_移開後立刻關掉() {
    // 計時器還沒來得及觸發，滑鼠先移進來。
    let mut h = Harness::showing(single(5));
    h.clock.advance(TimeSpan::from_secs(9));

    h.toast.pointer_entered();
    h.toast.pointer_left();

    assert_eq!(h.toast.next_tick(), Some(TimeSpan::ZERO));
    assert_eq!(h.tick(), DISMISSED);
}

#[test]
fn 開著時收到新內容_換掉並重新計時() {
    let mut h = Harness::showing(single(12));
    assert_eq!(h.after(10.0), NOTHING);

    h.toast.present(summary(5));

    assert_eq!(h.toast.view().unwrap().lines.len(), 5);
    assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_secs(5)));
}

#[test]
fn 滑鼠停著時收到新內容_移開才開始計時() {
    let mut h = Harness::showing(single(12));
    h.toast.pointer_entered();

    h.toast.present(summary(5));
    assert_eq!(h.toast.next_tick(), None);
    assert_eq!(h.after(60.0), NOTHING);

    h.toast.pointer_left();
    assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_secs(5)));
}

#[test]
fn 關掉之後再顯示一律計時() {
    // 上一則是滑鼠停著時按 ✕ 關掉的，沒有「移開」的事件。
    let mut h = Harness::showing(single(12));
    h.toast.pointer_entered();
    assert_eq!(h.close(), DISMISSED);

    h.toast.present(single(5));
    assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_secs(5)));
    h.toast.present(single(7));
    assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_secs(7)));
}

#[test]
fn 剛顯示時不管滑鼠在哪裡都計時() {
    // 視窗還藏著，UI 層就說滑鼠在它上面（C# 版的 IsMouseOver 也可能是隱藏前的舊值）。
    let mut h = Harness::new();
    h.toast.pointer_entered();

    h.toast.present(single(5));

    assert_eq!(h.toast.next_tick(), Some(TimeSpan::from_secs(5)));
}

#[test]
fn 單筆點空白處開那筆run_開起來才關掉() {
    let mut h = Harness::showing(single(12));

    assert_eq!(h.click_blank(), open(run_url(1)));
    assert!(h.toast.is_visible());

    let error = CoreError::Os { code: 1155, message: "沒有應用程式與這個檔案關聯".to_owned() };
    assert_eq!(h.opened(Err(error)), NOTHING);
    assert!(h.toast.is_visible());
    assert!(h.log().contains("開啟連結失敗"), "{}", h.log());

    assert_eq!(h.opened(Ok(())), DISMISSED);
}

#[test]
fn 彙總點某一行開那筆_點空白處開主視窗() {
    let mut h = Harness::showing(summary(12));
    assert_eq!(h.click_line(2), open(run_url(3)));
    assert_eq!(h.opened(Ok(())), DISMISSED);

    h.toast.present(summary(12));
    assert_eq!(h.click_blank(), (Some(ToastEffect::OpenMainWindow), true));
    assert!(!h.toast.is_visible());
    // 已經換掉的內容的行。
    assert_eq!(h.click_line(0), NOTHING);
}

#[test]
fn 不是github的網址不開_提示留著() {
    for url in [Some(Uri::parse("https://github.com.evil.example/a").unwrap()), None] {
        let mut content = summary(12);
        content.lines[0].url = url.clone();
        let mut h = Harness::showing(content);

        assert_eq!(h.click_line(0), NOTHING);

        assert!(h.toast.is_visible());
        let shown = url.map_or_else(|| "about:blank".to_owned(), |url| url.to_string());
        assert!(h.log().contains(&format!("網址不是 https://github.com/，不開啟：{shown}")), "{}", h.log());
    }

    let mut h = Harness::showing(ToastContent { open_url: Uri::parse("http://github.com/a"), ..single(12) });
    assert_eq!(h.click_blank(), NOTHING);
    assert!(h.toast.is_visible());
}

#[test]
fn 要在框上按下又放開才算點空白處() {
    let mut h = Harness::showing(summary(12));
    // 在別的地方按下、移進來放開。
    assert_eq!(h.release(), NOTHING);
    // 按下之後移出去才放開。
    h.toast.frame_pressed();
    h.toast.pointer_left();
    assert_eq!(h.release(), NOTHING);
    // 按下之後時間到。
    h.toast.frame_pressed();
    assert_eq!(h.after(12.0), DISMISSED);
    h.toast.present(summary(12));
    assert_eq!(h.release(), NOTHING);
}

#[test]
fn 程式結束之後不再顯示() {
    let mut h = Harness::showing(single(12));

    h.toast.shut_down();
    assert_eq!((h.toast.view(), h.toast.next_tick()), (None, None));
    h.toast.present(single(12));

    assert!(!h.toast.is_visible());
    assert_eq!(h.close(), NOTHING);
}

#[test]
fn 位置是主螢幕工作區右下角() {
    let work_area = PixelRect { left: 0, top: 0, right: 2560, bottom: 1392 };
    for (scale, expected) in [(1.0, (2224, 1276)), (1.25, (2220, 1272)), (1.5, (2216, 1268)), (1.1, (2222, 1274))] {
        assert_eq!(toast_position(work_area, 320, 100, scale), expected, "{scale}");
    }
    // 主螢幕的工作區不一定從 0 開始（工作列在左邊或上面）；比工作區大時照樣貼右下角。
    let work_area = PixelRect { left: 62, top: 40, right: 300, bottom: 200 };
    assert_eq!(toast_position(work_area, 320, 100, 1.0), (-36, 84));
}

#[test]
fn 標頭圖示取不小於顯示大小的最小一格() {
    let frames = [32, 16, 24, 48, 24];
    for (pixels, expected) in [(16.0, 1), (16.5, 2), (24.0, 2), (25.0, 0), (48.0, 3), (100.0, 3)] {
        assert_eq!(header_icon_frame(&frames, pixels), Some(expected), "{pixels}");
    }
    // 都不夠大而且一樣大時取前面的。
    assert_eq!(header_icon_frame(&[8, 12, 12], 16.0), Some(1));
    assert_eq!(header_icon_frame(&[], 16.0), None);
}
