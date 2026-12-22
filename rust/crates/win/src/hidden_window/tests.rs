use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, HWND_BROADCAST, IsWindow, MSG, PM_NOREMOVE, PM_REMOVE, PeekMessageW, RegisterWindowMessageW,
    SendMessageW, WM_NULL, WM_USER,
};

use super::*;
use crate::test_desktop::{Recorder, hidden_window, on_private_desktop, pump_one, pump_until};

/// 測試用的一則訊息。
const PROBE: u32 = WM_USER + 1;

fn send(window: &HiddenWindow, id: u32) -> isize {
    // SAFETY: 視窗屬於這個執行緒，直接呼叫視窗程序。
    unsafe { SendMessageW(window.handle().hwnd(), id, 0, 0) }
}

/// 錯誤記在 `Recorder` 裡的視窗。
fn recording_window() -> (HiddenWindow, Recorder) {
    let errors = Recorder::default();
    let recorded = errors.clone();
    (HiddenWindow::new(move |error| recorded.push(error.type_name())).unwrap(), errors)
}

#[test]
fn 收得到廣播() {
    on_private_desktop(|| {
        let window = hidden_window();
        let name = wide(&format!("iigy-test-broadcast-{}", std::process::id()));
        // SAFETY: 名稱以 0 結尾。
        let message = unsafe { RegisterWindowMessageW(name.as_ptr()) };
        let received = Rc::new(Cell::new(0));
        let count = received.clone();
        let _subscription = window.subscribe(move |received| {
            if received.id == message {
                count.set(count.get() + 1);
            }
            None
        });
        // 只會送到這個桌面上的視窗。
        // SAFETY: 訊息不帶指標。
        assert_ne!(unsafe { PostMessageW(HWND_BROADCAST, message, 0, 0) }, 0);
        pump_until("廣播", || received.get() == 1);
    });
}

#[test]
fn 處理常式依序詢問直到有人處理() {
    let window = hidden_window();
    let order = Recorder::default();
    let (first, second, third) = (order.clone(), order.clone(), order.clone());
    let _first = window.subscribe(move |message| {
        (message.id == PROBE).then(|| first.push("1"));
        None
    });
    let second = window.subscribe(move |message| {
        (message.id == PROBE).then(|| {
            second.push("2");
            22
        })
    });
    let _third = window.subscribe(move |message| {
        (message.id == PROBE).then(|| {
            third.push("3");
            33
        })
    });
    assert_eq!(send(&window, PROBE), 22);
    assert_eq!(order.take(), ["1", "2"]);
    drop(second);
    assert_eq!(send(&window, PROBE), 33);
    assert_eq!(order.take(), ["1", "3"]);
}

#[test]
fn 處理途中移除的處理常式不再呼叫() {
    let window = hidden_window();
    let later: Rc<RefCell<Option<Subscription>>> = Rc::default();
    let slot = later.clone();
    let _first = window.subscribe(move |message| {
        if message.id == PROBE {
            slot.take();
        }
        None
    });
    let called = Rc::new(Cell::new(false));
    let flag = called.clone();
    *later.borrow_mut() = Some(window.subscribe(move |message| {
        flag.set(flag.get() || message.id == PROBE);
        None
    }));
    send(&window, PROBE);
    assert!(!called.get());
}

#[test]
fn 處理常式與工作的panic交給錯誤回呼() {
    let (window, errors) = recording_window();
    let _subscription = window.subscribe(|message| {
        assert_ne!(message.id, PROBE, "故意的");
        None
    });
    // 沒有人處理時用預設處理，回 0。
    assert_eq!(send(&window, PROBE), 0);
    assert_eq!(errors.take(), ["Panic"]);

    let ran = Arc::new(AtomicBool::new(false));
    let flag = ran.clone();
    window.poster().post(|| panic!("故意的"));
    window.poster().post(move || flag.store(true, Ordering::SeqCst));
    pump_until("後面的工作照樣執行", || ran.load(Ordering::SeqCst));
    assert_eq!(errors.take(), ["Panic"]);
}

#[test]
fn 錯誤回呼自己panic也不會中止行程() {
    let window = HiddenWindow::new(|_| panic!("故意的")).unwrap();
    let _subscription = window.subscribe(|message| {
        assert_ne!(message.id, PROBE, "故意的");
        None
    });
    assert_eq!(send(&window, PROBE), 0);
}

#[test]
fn 多個執行緒排的工作都在ui執行緒上依序執行() {
    const THREADS: usize = 4;
    const JOBS: usize = 500;
    let window = hidden_window();
    let ui_thread = thread::current().id();
    let next: Arc<[AtomicUsize; THREADS]> = Arc::default();
    let workers: Vec<_> = (0..THREADS)
        .map(|worker| {
            let (poster, next) = (window.poster(), next.clone());
            thread::spawn(move || {
                for job in 0..JOBS {
                    let next = next.clone();
                    poster.post(move || {
                        assert_eq!(thread::current().id(), ui_thread);
                        // 同一個執行緒排的，順序不變。
                        assert_eq!(next[worker].fetch_add(1, Ordering::SeqCst), job);
                    });
                }
            })
        })
        .collect();
    pump_until("全部的工作", || next.iter().all(|done| done.load(Ordering::SeqCst) == JOBS));
    for worker in workers {
        worker.join().unwrap();
    }
}

/// 目前佇列裡有幾則叫醒訊息；會取走並執行它們之中的第一則。
fn take_wake() -> Option<MSG> {
    let mut message = MSG::default();
    // SAFETY: 指標指向有效的區域變數。
    let found = unsafe { PeekMessageW(&mut message, ptr::null_mut(), WAKE_MESSAGE, WAKE_MESSAGE, PM_REMOVE) };
    (found != 0).then_some(message)
}

#[test]
fn 同時只有一則叫醒訊息() {
    let window = hidden_window();
    let done = Arc::new(AtomicUsize::new(0));
    for _ in 0..100 {
        let done = done.clone();
        window.poster().post(move || {
            done.fetch_add(1, Ordering::SeqCst);
        });
    }
    // 不會立刻執行。
    assert_eq!(done.load(Ordering::SeqCst), 0);
    for expected in 1..=100 {
        let message = take_wake().expect("一則叫醒訊息");
        assert!(take_wake().is_none(), "只有一則");
        // SAFETY: 剛取出的訊息。
        unsafe { DispatchMessageW(&message) };
        assert_eq!(done.load(Ordering::SeqCst), expected);
    }
    assert!(take_wake().is_none());
}

#[test]
fn 工作裡的訊息迴圈照樣執行後面的工作() {
    let window = hidden_window();
    let second_ran = Arc::new(AtomicBool::new(false));
    let first_done = Arc::new(AtomicBool::new(false));
    let (seen, finished) = (second_ran.clone(), first_done.clone());
    // 像是在工作裡開對話框。
    window.poster().post(move || {
        pump_until("第二件工作", || seen.load(Ordering::SeqCst));
        finished.store(true, Ordering::SeqCst);
    });
    let flag = second_ran.clone();
    window.poster().post(move || flag.store(true, Ordering::SeqCst));
    pump_until("第一件工作", || first_done.load(Ordering::SeqCst));
}

#[test]
fn 訊息佇列滿了工作也不會漏掉() {
    let window = hidden_window();
    // SAFETY: 訊息不帶指標；佇列滿了就失敗（預設 10,000 則）。
    while unsafe { PostMessageW(window.handle().hwnd(), WM_NULL, 0, 0) } != 0 {}

    let ran = Recorder::default();
    let done = Arc::new(Mutex::new(Vec::new()));
    let (from_ui, from_worker) = (done.clone(), done.clone());
    let poster = window.poster();
    thread::spawn(move || poster.post(move || from_worker.lock().push("worker"))).join().unwrap();
    window.poster().post(move || from_ui.lock().push("ui"));
    pump_until("兩件工作", || done.lock().len() == 2);
    assert_eq!(*done.lock(), ["worker", "ui"]);
    drop(ran);

    // 只有 UI 執行緒自己排、佇列又是滿的。
    while pump_one() {}
    // SAFETY: 同上。
    while unsafe { PostMessageW(window.handle().hwnd(), WM_NULL, 0, 0) } != 0 {}
    let alone = done.clone();
    window.poster().post(move || alone.lock().push("alone"));
    pump_until("單獨的工作", || done.lock().len() == 3);
}

#[test]
fn 視窗摧毀後排的工作直接丟掉() {
    let window = hidden_window();
    let poster = window.poster();
    let handle = window.handle();
    let owned = Arc::new(());
    let (waiting, late) = (owned.clone(), owned.clone());
    poster.post(move || panic!("不該執行 {waiting:?}"));
    drop(window);
    // SAFETY: 只查詢。
    assert_eq!(unsafe { IsWindow(handle.hwnd()) }, 0);
    poster.post(move || panic!("不該執行 {late:?}"));
    // 工作擁有的東西都已經釋放，也沒有留下訊息。
    assert_eq!(Arc::strong_count(&owned), 1);
    let mut message = MSG::default();
    // SAFETY: 指標指向有效的區域變數。
    assert_eq!(unsafe { PeekMessageW(&mut message, ptr::null_mut(), WAKE_MESSAGE, WAKE_MESSAGE, PM_NOREMOVE) }, 0);
}

#[test]
fn 可以在處理常式裡丟掉最後一份視窗() {
    let window = HiddenWindow::new(|error| panic!("{error}")).unwrap();
    let handle = window.handle();
    let slot = Rc::new(RefCell::new(None));
    let holder = slot.clone();
    let subscription = window.subscribe(move |message| {
        if message.id == PROBE {
            drop(holder.take());
        }
        None
    });
    *slot.borrow_mut() = Some(window);
    // SAFETY: 視窗屬於這個執行緒。
    unsafe { SendMessageW(handle.hwnd(), PROBE, 0, 0) };
    // SAFETY: 只查詢。
    assert_eq!(unsafe { IsWindow(handle.hwnd()) }, 0);
    drop(subscription);
}

#[test]
fn 別人要求關閉時不理會() {
    let window = hidden_window();
    assert_eq!(send(&window, WM_CLOSE), 0);
    // SAFETY: 只查詢。
    assert_ne!(unsafe { IsWindow(window.handle().hwnd()) }, 0);
}
