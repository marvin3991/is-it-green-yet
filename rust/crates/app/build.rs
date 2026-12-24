//! 編譯 `ui/app.slint`，並把圖示、版本資訊與 manifest 寫進 exe。

use std::env;

/// 和 C# 版同一個圖示檔（`Assets/app.ico`）。編號是 1：視窗用它設自己的圖示（src/app_window.rs 的 `ICON_RESOURCE`）。
const ICON: &str = "../../../src/IsItGreenYet.App/Assets/app.ico";

const SLINT_EDITION: (u32, u32) = (1, 19);

fn main() {
    // 測試靠元件的名稱找元件，要有除錯資訊；正式建置不留。用 release 跑測試時自己設這個環境變數。
    const DEBUG_INFO: &str = "SLINT_EMIT_DEBUG_INFO";
    println!("cargo::rerun-if-env-changed={DEBUG_INFO}");
    let debug_info = env::var("PROFILE").is_ok_and(|profile| profile == "debug") || env::var_os(DEBUG_INFO).is_some();
    let config = slint_build::CompilerConfiguration::new()
        // 語言的行為照這一版；tests/support/gallery.rs 也要相同。
        .with_edition(SLINT_EDITION)
        // 沒有用到現成的控制項，只借它的預設值（例如文字顏色）；全部都另外寫明了。
        .with_style("fluent-dark".to_owned())
        .with_debug_info(debug_info);
    slint_build::compile_with_config("ui/app.slint", config).expect("ui/app.slint 編譯失敗");

    if debug_info {
        // 測試裡用 `slint!` 巨集寫的畫面也要有。
        println!("cargo::rustc-env={DEBUG_INFO}=1");
    }

    println!("cargo::rerun-if-changed={ICON}");
    println!("cargo::rerun-if-changed=app.manifest");
    windows_resources();
    // 匯入的 DLL 只從 System32 找（LOAD_LIBRARY_SEARCH_SYSTEM32）：平常先找 exe 所在的資料夾，在「下載」裡執行時
    // 會載入旁邊別人放的 dwmapi.dll、winhttp.dll。C# 版的 exe 也是這樣設。測試的執行檔也套用，才測得到。
    println!("cargo::rustc-link-arg=/DEPENDENTLOADFLAG:0x800");
    // wtsapi32.dll 自己又匯入 sspicli.dll，那一層不照上面的設定。延後到第一次用到才載入，
    // 那時 `process_info::load_system_libraries_only` 已經擋住了。
    println!("cargo::rustc-link-arg=/DELAYLOAD:wtsapi32.dll");
    println!("cargo::rustc-link-arg=delayimp.lib");
}

/// 欄位同 C# 版的 exe。
fn windows_resources() {
    const NAME: &str = "IsItGreenYet";
    const NEUTRAL_LANGUAGE: u16 = 0;
    let version = iigy_version::INFORMATIONAL_VERSION;
    let number = version.split_once('+').map_or(version, |(number, _)| number);
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_language(NEUTRAL_LANGUAGE)
        .set_icon(ICON)
        .set_manifest_file("app.manifest")
        .set("FileDescription", NAME)
        .set("ProductName", NAME)
        .set("CompanyName", NAME)
        .set("InternalName", "IsItGreenYet.exe")
        .set("OriginalFilename", "IsItGreenYet.exe")
        .set("LegalCopyright", "Copyright (c) 2026 Marvin (marvin3991)")
        .set("Comments", "一眼看到自己名下所有 repo 的 GitHub Actions 是否綠燈")
        .set("FileVersion", &format!("{number}.0"))
        .set("ProductVersion", version);
    resource.compile().expect("寫入版本資訊失敗");
}
