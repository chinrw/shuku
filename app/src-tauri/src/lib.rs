//! 桌面和 Android 客户端的外壳。窗口先打开客户端自带的服务器列表页（`app/ui`），选中服务器后
//! 直接跳到那个服务器的网页端，页面、接口和图片都由服务器提供，不经过这里。

mod updates;

use tauri::{WebviewUrl, WebviewWindowBuilder, webview::NewWindowResponse};
use tauri_plugin_opener::OpenerExt;

/// 服务器列表页的地址。Tauri 在 Windows 和 Android 上用 `http://tauri.localhost` 提供自带的
/// 页面，其他平台用 `tauri://localhost`。
#[cfg(any(windows, target_os = "android"))]
const HOME: &str = "http://tauri.localhost/index.html";
#[cfg(not(any(windows, target_os = "android")))]
const HOME: &str = "tauri://localhost/index.html";

fn init_script(home: &str, android: bool) -> String {
    // 服务器的网页端看到 `window.shukuApp` 就知道自己在客户端里，左上角的书库名改成
    // 回到服务器列表。脚本在每次加载页面前运行，但仅在启动页或绑定了 Shuku 服务器
    // 上下文的源上暴露 `window.shukuApp`，不向页内打开的外部三方网页暴露。
    format!(
        "(function(){{\
var home={home:?},hOrigin=new URL(home).origin;\
var parts=location.hash.slice(1).split('&').filter(Boolean);\
var hit=parts.find(function(p){{return p.indexOf('_shuku_server=')===0;}});\
var sid=null;\
if(hit){{try{{sid=decodeURIComponent(hit.slice(14))||null;}}catch(_){{sid=null;}}}}\
if(!sid){{sid=(history.state&&history.state.__shukuServer)||null;}}\
if(!sid&&location.origin!==hOrigin){{try{{sid=sessionStorage.getItem('shuku.serverId');}}catch(_){{}}}}\
if(sid&&location.origin!==hOrigin){{\
try{{sessionStorage.setItem('shuku.serverId',sid);}}catch(_){{}}\
if(hit||!(history.state&&history.state.__shukuServer===sid)){{\
var kept=parts.filter(function(p){{return p.indexOf('_shuku_server=')!==0;}}).join('&');\
var st=(history.state&&typeof history.state==='object')?Object.assign({{}},history.state,{{__shukuServer:sid}}):{{__shukuServer:sid}};\
history.replaceState(st,'',location.pathname+location.search+(kept?'#'+kept:''));\
}}\
var wrap=function(fn){{return function(s,t,u){{var n=(s&&typeof s==='object')?Object.assign({{}},s,{{__shukuServer:sid}}):{{__shukuServer:sid}};return arguments.length>2?fn.call(history,n,t,u):fn.call(history,n,t);}};}};\
history.pushState=wrap(history.pushState);\
history.replaceState=wrap(history.replaceState);\
home=home+'?server='+encodeURIComponent(sid);\
}}\
if(location.origin===hOrigin||sid){{\
window.shukuApp=Object.freeze({{home:home,android:{android},offline:{android}}});\
}}\
}})();"
    )
}

fn main_window(app: &tauri::AppHandle) -> WebviewWindowBuilder<'_, tauri::Wry, tauri::AppHandle> {
    let script = init_script(HOME, cfg!(target_os = "android"));
    let handle = app.clone();
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .initialization_script(&script)
        // 网页端用新窗口打开的链接（来源网址等）交给系统浏览器，客户端只有一个窗口。
        // 只转交网页地址，file: 之类的会让系统打开本机文件或程序。Android 不支持这个
        // 回调，那里的 WebView 在当前页面打开这类链接，按返回键回来。
        .on_new_window(move |url, _features| {
            if matches!(url.scheme(), "http" | "https")
                && let Err(error) = handle.opener().open_url(url.as_str(), None::<&str>)
            {
                eprintln!("打开 {url} 失败：{error}");
            }
            NewWindowResponse::Deny
        });
    #[cfg(desktop)]
    let builder = builder
        .title("Shuku")
        .inner_size(1200.0, 820.0)
        .min_inner_size(360.0, 480.0);
    builder
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "android")]
    let builder = builder
        .plugin(
            tauri::plugin::Builder::<_, ()>::new("lan")
                .setup(|_, api| {
                    api.register_android_plugin("io.github.chinrw.shuku", "LocalNetworkPlugin")?;
                    Ok(())
                })
                .build(),
        )
        .plugin(
            tauri::plugin::Builder::<_, ()>::new("nav")
                .setup(|_, api| {
                    api.register_android_plugin("io.github.chinrw.shuku", "NavigationPlugin")?;
                    Ok(())
                })
                .build(),
        )
        .plugin(
            tauri::plugin::Builder::<_, ()>::new("offline")
                .setup(|_, api| {
                    api.register_android_plugin("io.github.chinrw.shuku", "OfflinePlugin")?;
                    Ok(())
                })
                .build(),
        )
        // UpdateInstallerPlugin is intentionally omitted from build.rs/capabilities so only
        // Rust's local-only `install_client_update` command can invoke it over JNI.
        .plugin(
            tauri::plugin::Builder::<_, ()>::new("update-installer")
                .setup(|app, api| {
                    use tauri::Manager;
                    let handle = api.register_android_plugin(
                        "io.github.chinrw.shuku",
                        "UpdateInstallerPlugin",
                    )?;
                    app.manage(updates::UpdateInstaller(handle));
                    Ok(())
                })
                .build(),
        );
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    builder
        .invoke_handler(tauri::generate_handler![
            updates::client_info,
            updates::check_client_update,
            updates::install_client_update
        ])
        // 插件默认在页面里拦截 target="_blank" 的点击，改走 IPC；服务器的页面是远程页面，
        // 没有 IPC 权限，点击会被吞掉。新窗口统一由下面的 on_new_window 处理。
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .setup(|app| {
            #[cfg(target_os = "android")]
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    updates::cleanup_stale_updates_on_startup(handle).await;
                });
            }
            main_window(app.handle()).build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("启动 Shuku 客户端失败")
        .run(|_app, _event| {
            // 进程还在、原来的 Activity 已销毁时不会再跑 setup。
            #[cfg(target_os = "android")]
            if let tauri::RunEvent::ActivityRequested { activity_id, .. } = _event {
                main_window(_app)
                    .activity_id(activity_id)
                    .build()
                    .expect("恢复 Shuku 窗口失败");
            }
        });
}

#[cfg(test)]
mod tests {
    use super::init_script;
    use std::collections::BTreeMap;
    use tauri::utils::{
        acl::{ExecutionContext, capability::Capability, resolved::Resolved},
        platform::Target,
    };

    #[test]
    fn init_script_guards_malformed_hash_arity_and_external_origins() {
        let android = init_script("http://tauri.localhost/index.html", true);
        assert!(
            android
                .contains("try{sid=decodeURIComponent(hit.slice(14))||null;}catch(_){sid=null;}")
        );
        assert!(android.contains("arguments.length>2?fn.call(history,n,t,u):fn.call(history,n,t)"));
        assert!(android.contains("if(location.origin===hOrigin||sid){window.shukuApp=Object.freeze({home:home,android:true,offline:true});}"));

        let desktop = init_script("tauri://localhost/index.html", false);
        assert!(desktop.contains("if(location.origin===hOrigin||sid){window.shukuApp=Object.freeze({home:home,android:false,offline:false});}"));
    }

    #[test]
    fn offline_commands_are_scoped_to_the_local_android_launcher() {
        let manifest = serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/acl-manifests.json"
        )))
        .unwrap();
        let capabilities: BTreeMap<String, Capability> =
            serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/capabilities.json")))
                .unwrap();
        for target in [
            Target::Android,
            Target::Linux,
            Target::Windows,
            Target::MacOS,
        ] {
            let acl = Resolved::resolve(&manifest, capabilities.clone(), target).unwrap();
            for command in [
                "plugin:nav|arm_history_clear",
                "plugin:offline|open_library",
                "plugin:offline|download_book",
            ] {
                if target == Target::Android {
                    let grants = &acl.allowed_commands[command];
                    assert_eq!(grants.len(), 1);
                    assert!(matches!(grants[0].context, ExecutionContext::Local));
                    assert_eq!(grants[0].windows[0].as_str(), "main");
                    assert_eq!(grants[0].windows.len(), 1);
                    assert!(grants[0].webviews.is_empty());
                } else {
                    assert!(!acl.allowed_commands.contains_key(command));
                }
            }
            for command in [
                "client_info",
                "check_client_update",
                "install_client_update",
            ] {
                let grants = &acl.allowed_commands[command];
                assert_eq!(grants.len(), 1);
                assert!(matches!(grants[0].context, ExecutionContext::Local));
                assert_eq!(grants[0].windows[0].as_str(), "main");
                assert_eq!(grants[0].windows.len(), 1);
                assert!(grants[0].webviews.is_empty());
            }
            assert!(
                !acl.allowed_commands
                    .keys()
                    .any(|cmd| cmd.starts_with("plugin:update-installer|")),
                "Android update-installer plugin must never be directly exposed to webviews"
            );
        }
    }
}
