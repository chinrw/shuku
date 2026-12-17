fn main() {
    println!("cargo:rerun-if-env-changed=SHUKU_CLIENT_CHANNEL");
    let commands = tauri_build::AppManifest::new().commands(&[
        "client_info",
        "check_client_update",
        "install_client_update",
    ]);
    let lan = tauri_build::InlinedPlugin::new().commands(&["after_failure"]);
    let nav = tauri_build::InlinedPlugin::new().commands(&["arm_history_clear"]);
    let offline = tauri_build::InlinedPlugin::new().commands(&["open_library", "download_book"]);
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(commands)
            .plugin("lan", lan)
            .plugin("nav", nav)
            .plugin("offline", offline),
    )
    .expect("生成客户端权限失败");
}
