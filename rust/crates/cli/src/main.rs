use iigy_cli::cli_app;
use iigy_cli::cli_environment::SystemEnvironment;
use iigy_cli::console::{standard_error, standard_output};
use iigy_core::error::install_panic_hook;
use iigy_win::process_info;

/// 只把參數與主控台交給 [`cli_app::run`]；未預期的錯誤在那裡接住（第二階段 spec §10.6 第 2 列）。
fn main() {
    // 預設會把 panic 的訊息印到 stderr；那裡只能有固定的英文說明（§10.3）。
    install_panic_hook(|_| {});
    // 做不到時照常執行，只是少一層保護。
    let _ = process_info::load_system_libraries_only();

    // 不是合法 Unicode 的參數也只是「不認得的參數」，不能讓程式 panic。
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let exit_code = cli_app::run(&args, &mut standard_output(), &mut standard_error(), &SystemEnvironment::default());
    std::process::exit(exit_code);
}
