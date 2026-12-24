//! 從外面看視窗：UI 自動化的用戶端，和報讀軟體（朗讀程式、NVDA）用的是同一套介面。
//!
//! 用戶端不可以在畫視窗的那條執行緒上跑：它會等視窗回答，視窗的執行緒就卡住了。所以每次都另外開一條，掛在同一個
//! 看不到的桌面上；結果從頻道送回來，視窗的執行緒照常處理訊息。

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    AutomationElementMode_Full, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement,
    IUIAutomationFocusChangedEventHandler, IUIAutomationFocusChangedEventHandler_Impl, IUIAutomationInvokePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTextPattern, IUIAutomationTogglePattern, TreeScope_Subtree,
    UIA_AutomationIdPropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_FullDescriptionPropertyId, UIA_HasKeyboardFocusPropertyId, UIA_HelpTextPropertyId, UIA_InvokePatternId,
    UIA_IsEnabledPropertyId, UIA_IsExpandCollapsePatternAvailablePropertyId, UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsKeyboardFocusablePropertyId, UIA_IsPasswordPropertyId, UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId, UIA_IsValuePatternAvailablePropertyId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_PositionInSetPropertyId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId,
    UIA_SizeOfSetPropertyId, UIA_TextPatternId, UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId,
    UIA_ValueValuePropertyId,
};
use windows::core::{BSTR, Interface, implement};
use windows_sys::Win32::System::StationsAndDesktops::{GetThreadDesktop, SetThreadDesktop};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

use crate::window_handle::WindowHandle;

/// 用戶端每一步的結果；沒有那個元件、沒有那種動作時是錯誤。
pub use windows::core::Result;

/// 控制項的種類。
pub use windows::Win32::UI::Accessibility::{
    UIA_ButtonControlTypeId as BUTTON, UIA_CONTROLTYPE_ID as Kind, UIA_CheckBoxControlTypeId as CHECK_BOX,
    UIA_CustomControlTypeId as CUSTOM, UIA_EditControlTypeId as EDIT, UIA_GroupControlTypeId as GROUP,
    UIA_ListItemControlTypeId as LIST_ITEM, UIA_RadioButtonControlTypeId as RADIO_BUTTON,
    UIA_WindowControlTypeId as WINDOW,
};

/// 報讀軟體看得到的一個元件；沒有那種資訊時是 `None` 或空字串。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Element {
    /// 在樹的第幾層；視窗是 0。
    pub depth: usize,
    pub kind: Kind,
    pub name: String,
    pub description: String,
    pub help: String,
    pub id: String,
    pub value: Option<String>,
    pub enabled: bool,
    pub focusable: bool,
    pub focused: bool,
    pub password: bool,
    pub invokable: bool,
    /// 勾選（按下）了沒有。
    pub checked: Option<bool>,
    pub expanded: Option<bool>,
    pub selected: Option<bool>,
    /// 第幾個（從 1 開始）、一共幾個。
    pub position: Option<(i32, i32)>,
}

/// 用戶端；只在 [`outside`] 開的執行緒上用。
pub struct Client {
    automation: IUIAutomation,
}

/// 在另一條執行緒上執行 `work`，用的是目前這條執行緒的桌面。
pub fn outside<T: Send + 'static>(work: impl FnOnce(&Client) -> Result<T> + Send + 'static) -> Receiver<T> {
    let (results, receiver) = mpsc::channel();
    // SAFETY: 目前這條執行緒一直有桌面；控制代碼不必關。
    let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) } as isize;
    thread::spawn(move || {
        // SAFETY: 這條執行緒還沒有視窗；桌面在測試結束前都在。
        assert_ne!(unsafe { SetThreadDesktop(desktop as _) }, 0, "{}", crate::os_error::last());
        let outcome = Client::new().and_then(|client| work(&client));
        // 等的人已經放棄時沒有人收。
        let _ = results.send(outcome.expect("UI Automation"));
    });
    receiver
}

impl Client {
    fn new() -> Result<Self> {
        // SAFETY: 這條執行緒第一次用 COM；結束時由系統收掉。
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let automation: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            // 平常做任何動作之前都會先把視窗叫到前景、把焦點放過去。看不到的桌面沒有前景：只會等兩秒多，視窗也開始閃。
            automation.SetAutoSetFocus(false)?;
            Ok(Self { automation: automation.cast()? })
        }
    }

    /// 整個視窗，由外到內、由上到下。
    pub fn read(&self, window: WindowHandle) -> Result<Vec<Element>> {
        // SAFETY: 物件都是這條執行緒剛拿到的；視窗不在時只會回傳錯誤。
        unsafe {
            let cache = self.automation.CreateCacheRequest()?;
            for property in PROPERTIES {
                cache.AddProperty(property)?;
            }
            cache.SetTreeScope(TreeScope_Subtree)?;
            cache.SetAutomationElementMode(AutomationElementMode_Full)?;
            cache.SetTreeFilter(&self.automation.ControlViewCondition()?)?;
            let root = self.automation.ElementFromHandleBuildCache(HWND(window.hwnd()), &cache)?;
            let mut elements = Vec::new();
            describe(&root, 0, &mut elements)?;
            Ok(elements)
        }
    }

    /// 這一種、名稱是 `name` 的第一個元件；沒有的話是錯誤。
    fn find(&self, window: WindowHandle, kind: Kind, name: &str) -> Result<IUIAutomationElement> {
        // SAFETY: 同上。
        unsafe {
            let condition = |property, value: VARIANT| self.automation.CreatePropertyCondition(property, &value);
            let named = condition(UIA_NamePropertyId, VARIANT::from(BSTR::from(name)))?;
            let kind = condition(UIA_ControlTypePropertyId, VARIANT::from(kind.0))?;
            let both = self.automation.CreateAndCondition(&named, &kind)?;
            self.automation.ElementFromHandle(HWND(window.hwnd()))?.FindFirst(TreeScope_Subtree, &both)
        }
    }

    /// 執行這個元件的主要動作，像報讀軟體的使用者按 Enter 那樣：有切換的切換，能選的選，其他的按一下。
    pub fn act(&self, window: WindowHandle, kind: Kind, name: &str) -> Result<()> {
        let element = self.find(window, kind, name)?;
        // SAFETY: 同上；沒有那種動作時是錯誤。
        unsafe {
            if let Ok(toggle) = element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                return toggle.Toggle();
            }
            let select = element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId);
            if let Ok(select) = select {
                return select.Select();
            }
            element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)?.Invoke()
        }
    }

    /// 輸入框的文字，報讀軟體逐字讀的那一份。
    pub fn text(&self, window: WindowHandle, name: &str) -> Result<String> {
        const ALL: i32 = -1;
        let element = self.find(window, EDIT, name)?;
        // SAFETY: 同上。
        unsafe {
            let text = element.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)?;
            Ok(text.DocumentRange()?.GetText(ALL)?.to_string())
        }
    }

    /// 把鍵盤焦點放到這個元件上。
    pub fn focus(&self, window: WindowHandle, kind: Kind, name: &str) -> Result<()> {
        // SAFETY: 同上。
        unsafe { self.find(window, kind, name)?.SetFocus() }
    }

    /// 把鍵盤焦點放到這一種的第一個元件上：名稱會變（列的名稱裡有每秒變的時間）時，先讀名稱再找會找不到。
    pub fn focus_first(&self, window: WindowHandle, kind: Kind) -> Result<()> {
        // SAFETY: 同上。
        unsafe {
            let kind = self.automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(kind.0))?;
            self.automation.ElementFromHandle(HWND(window.hwnd()))?.FindFirst(TreeScope_Subtree, &kind)?.SetFocus()
        }
    }

    /// 同 [`Self::focus_first`]，最後一個。
    pub fn focus_last(&self, window: WindowHandle, kind: Kind) -> Result<()> {
        // SAFETY: 同上；一個都沒有時是錯誤。
        unsafe {
            let kind = self.automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(kind.0))?;
            let found = self.automation.ElementFromHandle(HWND(window.hwnd()))?.FindAll(TreeScope_Subtree, &kind)?;
            found.GetElement(found.Length()? - 1)?.SetFocus()
        }
    }

    /// 每次焦點移動都送出得到焦點的元件的名稱，直到 `until` 的另一端丟掉。先送一個空字串，表示開始聽了。
    pub fn listen(&self, focused: Sender<String>, until: &Receiver<()>) -> Result<()> {
        let started = focused.clone();
        let handler: IUIAutomationFocusChangedEventHandler = FocusListener { focused }.into();
        // SAFETY: 處理常式在另外的執行緒上被呼叫，頻道可以跨執行緒用；結束之前拿掉。
        unsafe {
            self.automation.AddFocusChangedEventHandler(None, &handler)?;
            let _ = started.send(String::new());
            // 只會因為另一端不在了而結束，沒有人會送東西。
            let _ = until.recv();
            self.automation.RemoveFocusChangedEventHandler(&handler)
        }
    }
}

#[implement(IUIAutomationFocusChangedEventHandler)]
struct FocusListener {
    focused: Sender<String>,
}

impl IUIAutomationFocusChangedEventHandler_Impl for FocusListener_Impl {
    fn HandleFocusChangedEvent(&self, sender: windows::core::Ref<IUIAutomationElement>) -> Result<()> {
        let element = sender.ok()?;
        // 焦點的通知是整個登入工作階段共用的，使用者自己桌面上的程式也會送來：不是這個行程的，連名稱都不要問。
        // SAFETY: 通知期間元件有效。
        if unsafe { element.CurrentProcessId()? }.cast_unsigned() == std::process::id() {
            // SAFETY: 同上。
            let _ = self.focused.send(unsafe { element.CurrentName()? }.to_string());
        }
        Ok(())
    }
}

const PROPERTIES: [UIA_PROPERTY_ID; 20] = [
    UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
    UIA_FullDescriptionPropertyId,
    UIA_HelpTextPropertyId,
    UIA_AutomationIdPropertyId,
    UIA_IsValuePatternAvailablePropertyId,
    UIA_ValueValuePropertyId,
    UIA_IsEnabledPropertyId,
    UIA_IsKeyboardFocusablePropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_SelectionItemIsSelectedPropertyId,
    UIA_PositionInSetPropertyId,
    UIA_SizeOfSetPropertyId,
];

/// # Safety
/// `element` 要帶著 [`PROPERTIES`] 與整棵子樹的快取。
unsafe fn describe(element: &IUIAutomationElement, depth: usize, elements: &mut Vec<Element>) -> Result<()> {
    // SAFETY: 由呼叫端保證。
    unsafe {
        let value = |property| element.GetCachedPropertyValue(property);
        let text =
            |property| Ok::<_, windows::core::Error>(BSTR::try_from(&value(property)?).unwrap_or_default().to_string());
        let flag = |property| Ok::<_, windows::core::Error>(bool::try_from(&value(property)?).unwrap_or_default());
        let number = |property| Ok::<_, windows::core::Error>(i32::try_from(&value(property)?).unwrap_or_default());
        /// `ToggleState_On`、`ExpandCollapseState_Expanded`。
        const ON: i32 = 1;
        let state = |available, property| {
            Ok::<_, windows::core::Error>(if flag(available)? { Some(number(property)? == ON) } else { None })
        };
        let (position, size) = (number(UIA_PositionInSetPropertyId)?, number(UIA_SizeOfSetPropertyId)?);
        elements.push(Element {
            depth,
            kind: Kind(number(UIA_ControlTypePropertyId)?),
            name: text(UIA_NamePropertyId)?,
            description: text(UIA_FullDescriptionPropertyId)?,
            help: text(UIA_HelpTextPropertyId)?,
            id: text(UIA_AutomationIdPropertyId)?,
            value: if flag(UIA_IsValuePatternAvailablePropertyId)? {
                Some(text(UIA_ValueValuePropertyId)?)
            } else {
                None
            },
            enabled: flag(UIA_IsEnabledPropertyId)?,
            focusable: flag(UIA_IsKeyboardFocusablePropertyId)?,
            focused: flag(UIA_HasKeyboardFocusPropertyId)?,
            password: flag(UIA_IsPasswordPropertyId)?,
            invokable: flag(UIA_IsInvokePatternAvailablePropertyId)?,
            checked: state(UIA_IsTogglePatternAvailablePropertyId, UIA_ToggleToggleStatePropertyId)?,
            expanded: state(
                UIA_IsExpandCollapsePatternAvailablePropertyId,
                UIA_ExpandCollapseExpandCollapseStatePropertyId,
            )?,
            selected: if flag(UIA_IsSelectionItemPatternAvailablePropertyId)? {
                Some(flag(UIA_SelectionItemIsSelectedPropertyId)?)
            } else {
                None
            },
            position: (size > 0).then_some((position, size)),
        });
        // 沒有子元件時是 null，套件當成錯誤。
        let Ok(children) = element.GetCachedChildren() else { return Ok(()) };
        for index in 0..children.Length()? {
            describe(&children.GetElement(index)?, depth + 1, elements)?;
        }
        Ok(())
    }
}
