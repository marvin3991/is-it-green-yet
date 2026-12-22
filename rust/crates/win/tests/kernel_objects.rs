//! 單一實例、喚回與刷新事件，以及命令列的檢查（SingleInstanceGuard.cs、CliTests.cs 的「預設環境」）。
//! 名稱都加上這個測試專用的後綴，不碰使用者正在跑的 App。

mod support;

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::mpsc;
use std::time::Duration;

use iigy_core::CoreError;
use iigy_win::app_probe::{open_refresh_signal, probe_app};
use iigy_win::{AppProbe, InstanceNames, SignalOpen, SingleInstanceGuard};
use support::{GENEROUS, unique_suffix};
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LocalFree, WAIT_OBJECT_0};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, WaitForSingleObject};

/// 確認「沒有發生」時等這麼久。
const QUIET: Duration = Duration::from_millis(300);

fn names() -> InstanceNames {
    InstanceNames::with_suffix(&unique_suffix())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// 建立或開啟具名物件，回傳它與「是不是新建的」。
fn owned(handle: *mut core::ffi::c_void) -> (OwnedHandle, bool) {
    // SAFETY: 只讀這個執行緒的錯誤碼；呼叫端剛剛才建立物件。
    let created_new = unsafe { GetLastError() } != ERROR_ALREADY_EXISTS;
    assert!(!handle.is_null());
    // SAFETY: 剛剛成功取得，由這裡擁有，用 CloseHandle 關閉。
    (unsafe { OwnedHandle::from_raw_handle(handle) }, created_new)
}

fn mutex(name: &str, security: *const SECURITY_ATTRIBUTES) -> (OwnedHandle, bool) {
    // SAFETY: 名稱以 0 結尾；安全性是 null 或指向有效的結構。
    owned(unsafe { CreateMutexW(security, 0, wide(name).as_ptr()) })
}

fn event(name: &str, manual_reset: bool, security: *const SECURITY_ATTRIBUTES) -> (OwnedHandle, bool) {
    // SAFETY: 同 [`mutex`]。
    owned(unsafe { CreateEventW(security, manual_reset.into(), 0, wide(name).as_ptr()) })
}

/// 有沒有訊號；AutoReset 事件的訊號會被取走。
fn is_set(event: &OwnedHandle) -> bool {
    // SAFETY: 控制代碼有效；時間是 0 表示只看目前的狀態。
    unsafe { WaitForSingleObject(event.as_raw_handle(), 0) == WAIT_OBJECT_0 }
}

/// 用拒絕所有人的安全性呼叫 `create`，模擬另一份以系統管理員身分執行、這裡沒有權限開啟。
fn with_everyone_denied<T>(create: impl FnOnce(*const SECURITY_ATTRIBUTES) -> T) -> T {
    let mut descriptor = ptr::null_mut();
    // SAFETY: 字串以 0 結尾；`descriptor` 指向有效的區域變數；最後一個參數可以是 null。
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide("D:(D;;GA;;;WD)").as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        )
    };
    assert_ne!(converted, 0);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let result = create(&attributes);
    // SAFETY: 上面的函式配置的，用 LocalFree 釋放；建立物件時系統已經複製過。
    unsafe { LocalFree(descriptor) };
    result
}

// ── 命令列的檢查 ──────────────────────────────────────────────────────

#[test]
fn 正式的名稱和dotnet版一樣() {
    let names = InstanceNames::default();
    assert_eq!(names.mutex, r"Local\IsItGreenYet.SingleInstance");
    assert_eq!(names.activate, r"Local\IsItGreenYet.Activate");
    assert_eq!(names.refresh, r"Local\IsItGreenYet.Refresh");
}

#[test]
fn 預設環境檢查完不持有mutex() {
    let names = names();
    let (app, _) = mutex(&names.mutex, ptr::null());

    assert_eq!(probe_app(&names.mutex).unwrap(), AppProbe::Running);

    // 模擬 App 的控制代碼關掉之後，命令列也沒有握著：重新啟動的 App 會是新建的。
    drop(app);
    assert!(mutex(&names.mutex, ptr::null()).1);
}

#[test]
fn 沒有app時回not_running() {
    assert_eq!(probe_app(&names().mutex).unwrap(), AppProbe::NotRunning);
}

#[test]
fn 開得到app建立的刷新事件() {
    let names = names();
    assert!(matches!(open_refresh_signal(&names.refresh).unwrap(), SignalOpen::Missing));

    let (app_event, _) = event(&names.refresh, false, ptr::null());
    let SignalOpen::Opened(signal) = open_refresh_signal(&names.refresh).unwrap() else { panic!("not opened") };
    signal.set().unwrap();

    assert!(is_set(&app_event));
}

#[test]
fn 存在但沒有權限和不存在分得出來() {
    let names = names();
    let _mutex = with_everyone_denied(|security| mutex(&names.mutex, security));
    let _event = with_everyone_denied(|security| event(&names.refresh, false, security));

    assert_eq!(probe_app(&names.mutex).unwrap(), AppProbe::AccessDenied);
    assert!(matches!(open_refresh_signal(&names.refresh).unwrap(), SignalOpen::AccessDenied));
}

#[test]
fn 同名的是別種核心物件時當成不存在() {
    let names = names();
    let _event = event(&names.mutex, false, ptr::null());
    let _mutex = mutex(&names.refresh, ptr::null());

    assert_eq!(probe_app(&names.mutex).unwrap(), AppProbe::NotRunning);
    assert!(matches!(open_refresh_signal(&names.refresh).unwrap(), SignalOpen::Missing));
}

#[test]
fn 不合法的名稱當成不存在() {
    // 反斜線只能用在 Local\ 或 Global\ 之後。
    assert_eq!(probe_app(r"NoSuchNamespace\name\x").unwrap(), AppProbe::NotRunning);
}

// ── 單一實例 ─────────────────────────────────────────────────────────

/// 監聽中的第一份；每次喚回送 `"activate"`、每次刷新送 `"refresh"`。
fn listening(names: &InstanceNames) -> (SingleInstanceGuard, mpsc::Receiver<&'static str>) {
    let (events, received) = mpsc::channel();
    let mut guard = SingleInstanceGuard::new(names).unwrap();
    assert!(guard.is_first_instance());
    let refresh = events.clone();
    guard.start_listening(move || events.send("activate").unwrap(), move || refresh.send("refresh").unwrap()).unwrap();
    (guard, received)
}

#[test]
fn 第二份會喚回第一份() {
    let names = names();
    let (first, received) = listening(&names);
    assert!(first.refresh_signal_error().is_none());
    assert_eq!(probe_app(&names.mutex).unwrap(), AppProbe::Running);

    let second = SingleInstanceGuard::new(&names).unwrap();
    assert!(!second.is_first_instance());
    assert!(second.refresh_signal_error().is_none());
    second.signal_existing_instance();
    drop(second);

    assert_eq!(received.recv_timeout(GENEROUS), Ok("activate"));
    // AutoReset：一次訊號只觸發一次。第二份結束之後第一份還在。
    assert!(received.recv_timeout(QUIET).is_err());
    assert_eq!(probe_app(&names.mutex).unwrap(), AppProbe::Running);
}

#[test]
fn 第二份不監聽也不建立刷新事件() {
    let names = names();
    // 只有 Mutex，沒有事件：模擬第一階段的 App。
    let _app = mutex(&names.mutex, ptr::null());

    let mut second = SingleInstanceGuard::new(&names).unwrap();
    second.start_listening(|| panic!("not the first instance"), || panic!("not the first instance")).unwrap();

    assert!(matches!(open_refresh_signal(&names.refresh).unwrap(), SignalOpen::Missing));
    second.signal_existing_instance();
}

#[test]
fn 關閉之後可以再當第一份() {
    let names = names();
    let (first, _received) = listening(&names);

    drop(first);

    assert_eq!(probe_app(&names.mutex).unwrap(), AppProbe::NotRunning);
    assert!(matches!(open_refresh_signal(&names.refresh).unwrap(), SignalOpen::Missing));
    assert!(SingleInstanceGuard::new(&names).unwrap().is_first_instance());
}

#[test]
fn 刷新訊號收得到而且和喚回同時發出也不漏() {
    let names = names();
    let (_first, received) = listening(&names);
    let SignalOpen::Opened(signal) = open_refresh_signal(&names.refresh).unwrap() else { panic!("not opened") };

    signal.set().unwrap();
    assert_eq!(received.recv_timeout(GENEROUS), Ok("refresh"));

    // 兩種同時發出，兩種都收得到。
    signal.set().unwrap();
    SingleInstanceGuard::new(&names).unwrap().signal_existing_instance();
    let mut both = [received.recv_timeout(GENEROUS).unwrap(), received.recv_timeout(GENEROUS).unwrap()];
    both.sort_unstable();
    assert_eq!(both, ["activate", "refresh"]);
}

#[test]
fn 開始監聽之前的刷新訊號不會漏掉() {
    let names = names();
    let mut guard = SingleInstanceGuard::new(&names).unwrap();
    let SignalOpen::Opened(signal) = open_refresh_signal(&names.refresh).unwrap() else { panic!("not opened") };
    signal.set().unwrap();

    let (events, received) = mpsc::channel();
    guard.start_listening(|| {}, move || events.send(()).unwrap()).unwrap();

    assert!(received.recv_timeout(GENEROUS).is_ok());
}

#[test]
fn 刷新事件被別人先建成manual_reset時一個訊號只觸發一次() {
    let names = names();
    let (foreign, _) = event(&names.refresh, true, ptr::null());
    let (_first, received) = listening(&names);
    let SignalOpen::Opened(signal) = open_refresh_signal(&names.refresh).unwrap() else { panic!("not opened") };

    signal.set().unwrap();

    assert_eq!(received.recv_timeout(GENEROUS), Ok("refresh"));
    assert!(received.recv_timeout(QUIET).is_err());
    assert!(!is_set(&foreign));
}

#[test]
fn mutex沒有權限開啟時當成第二份() {
    let names = names();
    let _app = with_everyone_denied(|security| mutex(&names.mutex, security));
    let _activate = with_everyone_denied(|security| event(&names.activate, false, security));

    let guard = SingleInstanceGuard::new(&names).unwrap();

    assert!(!guard.is_first_instance());
    guard.signal_existing_instance();
}

#[test]
fn 刷新事件建立失敗時照常啟動並留下原因() {
    let denied = names();
    let _event = with_everyone_denied(|security| event(&denied.refresh, false, security));
    let other_kind = names();
    let _mutex = mutex(&other_kind.refresh, ptr::null());

    const ACCESS_DENIED: i32 = 5;
    const INVALID_HANDLE: i32 = 6;
    for (names, expected) in [(&denied, ACCESS_DENIED), (&other_kind, INVALID_HANDLE)] {
        let (guard, received) = listening(names);
        assert!(matches!(guard.refresh_signal_error(), Some(CoreError::Os { code, .. }) if *code == expected));

        // 喚回視窗照樣可以用。
        SingleInstanceGuard::new(names).unwrap().signal_existing_instance();
        assert_eq!(received.recv_timeout(GENEROUS), Ok("activate"));
    }
}

#[test]
fn 關閉時不等卡住的事件處理() {
    let names = names();
    let mut guard = SingleInstanceGuard::new(&names).unwrap();
    let (entered, waiting) = mpsc::channel();
    let (release, stuck) = mpsc::channel::<()>();
    guard
        .start_listening(
            move || {
                entered.send(()).unwrap();
                let _ = stuck.recv();
            },
            || {},
        )
        .unwrap();
    guard.signal_existing_instance();
    waiting.recv_timeout(GENEROUS).unwrap();

    let started = std::time::Instant::now();
    drop(guard);

    assert!(started.elapsed() < GENEROUS);
    // 監聽執行緒還握著事件，但單一實例已經讓出來了。
    assert_eq!(probe_app(&names.mutex).unwrap(), AppProbe::NotRunning);
    drop(release);
}
