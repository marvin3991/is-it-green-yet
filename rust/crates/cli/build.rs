//! 把版本資訊寫進 exe，並設定 DLL 從哪裡找；做法同 iigy-app 的 build.rs。

/// 欄位同 C# 版的 exe。
fn main() {
    const NAME: &str = "IsItGreenYet-cli";
    const NEUTRAL_LANGUAGE: u16 = 0;
    let version = iigy_version::INFORMATIONAL_VERSION;
    let number = version.split_once('+').map_or(version, |(number, _)| number);
    println!("cargo::rerun-if-changed=build.rs");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_language(NEUTRAL_LANGUAGE)
        .set("FileDescription", NAME)
        .set("ProductName", "IsItGreenYet")
        .set("CompanyName", NAME)
        .set("InternalName", "IsItGreenYet-cli.exe")
        .set("OriginalFilename", "IsItGreenYet-cli.exe")
        .set("LegalCopyright", "Copyright (c) 2026 Marvin (marvin3991)")
        .set("Comments", "讀 IsItGreenYet 寫的狀態表，輸出一行 JSON 並用退出碼表示整體狀態")
        .set("FileVersion", &format!("{number}.0"))
        .set("ProductVersion", version);
    resource.compile().expect("寫入版本資訊失敗");
    // 匯入的 DLL 只從 System32 找，不從 exe 的資料夾找。
    println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
}
