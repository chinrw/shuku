//! 更新只使用安装包自带的渠道地址和桌面公钥，不信任漫画服务器提供的更新信息。
use reqwest::{StatusCode, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use tauri::AppHandle;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Channel {
    Stable,
    Nightly,
}

impl Channel {
    fn endpoint(self) -> &'static str {
        match self {
            Self::Stable => {
                "https://github.com/chinrw/shuku/releases/latest/download/client-update.json"
            }
            Self::Nightly => {
                "https://github.com/chinrw/shuku/releases/download/nightly/client-update.json"
            }
        }
    }
    fn asset(self, url: &Url, tag: &str) -> bool {
        let valid_tag = match self {
            Self::Nightly => tag == "nightly",
            Self::Stable => tag
                .strip_prefix('v')
                .and_then(|v| Version::parse(v).ok())
                .is_some_and(|v| v.pre.is_empty() && v.build.is_empty()),
        };
        valid_tag
            && url.origin().ascii_serialization() == "https://github.com"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url
                .path()
                .strip_prefix(&format!("/chinrw/shuku/releases/download/{tag}/"))
                .is_some_and(|file| file.starts_with("shuku-") && !file.contains('/'))
    }
}

#[derive(Deserialize)]
struct DesktopPackage {
    url: Url,
    signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    channel: Channel,
    tag: String,
    version: Version,
    build: u32,
    android: Url,
    platforms: std::collections::HashMap<String, DesktopPackage>,
}

fn number(version: &Version) -> Result<u32, String> {
    version
        .build
        .as_str()
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=2_100_000_000).contains(n))
        .ok_or_else(|| "客户端版本缺少有效构建号".into())
}

fn expected_build(version: &Version) -> Result<u32, String> {
    if !version.pre.is_empty() {
        return Err("客户端更新版本不能包含预发布标识".into());
    }
    if version.minor >= 1000 || version.patch >= 1000 {
        return Err("客户端更新版本号超出 Android 构建号编码范围".into());
    }
    let expected = version
        .major
        .checked_mul(1_000_000)
        .and_then(|n| n.checked_add(version.minor * 1000))
        .and_then(|n| n.checked_add(version.patch + 1))
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| (1..=2_100_000_000).contains(n))
        .ok_or_else(|| "客户端更新构建号超出范围".into())?;
    let actual = number(version)?;
    if actual != expected {
        return Err("客户端版本构建号与版本号不匹配".into());
    }
    Ok(actual)
}

fn is_newer(installed: &Version, candidate: &Version) -> bool {
    candidate.cmp_precedence(installed).is_gt()
}

fn platform() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        Some("android-aarch64".into())
    }
    #[cfg(desktop)]
    {
        #[cfg(target_os = "linux")]
        if !matches!(
            tauri::utils::platform::bundle_type(),
            Some(tauri::utils::config::BundleType::AppImage)
        ) {
            return None;
        }
        tauri_plugin_updater::target()
    }
}

#[derive(Serialize)]
pub(crate) struct ClientInfo {
    channel: Channel,
    version: String,
    managed: bool,
}

fn installation_channel() -> Channel {
    match option_env!("SHUKU_CLIENT_CHANNEL") {
        Some("nightly") => Channel::Nightly,
        _ => Channel::Stable,
    }
}

#[tauri::command]
pub(crate) fn client_info(app: AppHandle) -> ClientInfo {
    ClientInfo {
        channel: installation_channel(),
        version: app.package_info().version.to_string(),
        managed: platform().is_none(),
    }
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum Check {
    Available { version: String },
    Current,
    Unavailable,
    Managed,
}

async fn fetch(channel: Channel) -> Result<Option<(Manifest, Value)>, String> {
    let client = reqwest::Client::builder();
    // Android 没有初始化 reqwest 0.13 系统证书校验器的 JVM 桥，沿用公开 CA 根证书。
    #[cfg(target_os = "android")]
    let client = client.tls_certs_only(
        webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .map(|cert| reqwest::Certificate::from_der(cert))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?,
    );
    let response = client
        .timeout(Duration::from_secs(15))
        .user_agent("Shuku-client-updater")
        .build()
        .map_err(|e| e.to_string())?
        .get(channel.endpoint())
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let raw: Value = response
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let manifest: Manifest = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
    if manifest.channel != channel
        || expected_build(&manifest.version)? != manifest.build
        || !channel.asset(&manifest.android, &manifest.tag)
        || !manifest
            .android
            .path()
            .ends_with("/shuku-android-arm64.apk")
    {
        return Err("更新清单与所选渠道或构建号不符".into());
    }
    if manifest
        .platforms
        .values()
        .any(|package| !channel.asset(&package.url, &manifest.tag) || package.signature.is_empty())
    {
        return Err("桌面更新包缺少签名或不属于所选渠道".into());
    }
    Ok(Some((manifest, raw)))
}

#[tauri::command]
pub(crate) async fn check_client_update(
    app: AppHandle,
    channel: Option<Channel>,
) -> Result<Check, String> {
    let channel = channel.unwrap_or_else(installation_channel);
    let Some(target) = platform() else {
        return Ok(Check::Managed);
    };
    let Some((manifest, _)) = fetch(channel).await? else {
        return Ok(Check::Unavailable);
    };
    if target != "android-aarch64" && !manifest.platforms.contains_key(&target) {
        return Ok(Check::Unavailable);
    }
    if is_newer(&app.package_info().version, &manifest.version) {
        Ok(Check::Available {
            version: manifest.version.to_string(),
        })
    } else {
        Ok(Check::Current)
    }
}

#[tauri::command]
pub(crate) async fn install_client_update(
    app: AppHandle,
    channel: Channel,
    version: Version,
) -> Result<(), String> {
    let target = platform().ok_or("请通过包管理器更新")?;
    let (manifest, raw) = fetch(channel).await?.ok_or("此渠道没有客户端版本")?;
    if manifest.version != version || !is_newer(&app.package_info().version, &version) {
        return Err("版本已变化，请重新检查更新".into());
    }
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_opener::OpenerExt;
        let _ = (target, raw);
        app.opener()
            .open_url(manifest.android.as_str(), None::<&str>)
            .map_err(|e| e.to_string())
    }
    #[cfg(desktop)]
    {
        use tauri_plugin_updater::UpdaterExt;
        let update = app
            .updater_builder()
            .target(target)
            .endpoints(vec![
                Url::parse(channel.endpoint()).map_err(|e| e.to_string())?,
            ])
            .map_err(|e| e.to_string())?
            .version_comparator(|local, remote| is_newer(&local, &remote.version))
            .build()
            .map_err(|e| e.to_string())?
            .restore_update(raw)
            .map_err(|e| e.to_string())?
            .ok_or("没有更新版本")?;
        if !channel.asset(&update.download_url, &manifest.tag) {
            return Err("安装包不属于所选渠道".into());
        }
        update
            .download_and_install(|_, _| {}, || {})
            .await
            .map_err(|e| e.to_string())?;
        app.restart()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_release_versions_across_channels_and_legacy_builds() {
        let v = |s: &str| Version::parse(s).unwrap();
        let legacy = v("0.1.2+1003");
        let public = v("0.1.3");
        let published = v("0.1.3+1004");
        // 旧更新器还要求清单构建号严格递增，且签名绑定含 + 的完整版本。
        assert!(number(&published).unwrap() > number(&legacy).unwrap());
        assert!(is_newer(&legacy, &published));
        assert!(!is_newer(&public, &published));
        assert!(!is_newer(&public, &legacy));
        assert!(is_newer(&public, &v("0.1.4+1005")));
    }

    #[test]
    fn channel_asset_rejects_userinfo_query_fragment_and_mismatched_tags() {
        let ok = Url::parse(
            "https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk",
        )
        .unwrap();
        assert!(Channel::Nightly.asset(&ok, "nightly"));
        for bad in [
            "https://evil:pw@github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk",
            "https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk?x=1",
            "https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk#y",
        ] {
            let url = Url::parse(bad).unwrap();
            assert!(!Channel::Nightly.asset(&url, "nightly"), "{bad}");
        }
        let stable = Url::parse(
            "https://github.com/chinrw/shuku/releases/download/v0.1.3/shuku-android-arm64.apk",
        )
        .unwrap();
        assert!(Channel::Stable.asset(&stable, "v0.1.3"));
        assert!(!Channel::Stable.asset(&stable, "v0.01.3"));
        assert!(!Channel::Stable.asset(&stable, "nightly"));
    }

    #[test]
    fn expected_build_enforces_release_formula_and_monotonic_order() {
        let mut seed = 0x5348_554b_5503_u64;
        let mut next = || {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        for _ in 0..200 {
            let maj = next() % 2099;
            let min = next() % 1000;
            let pat = next() % 1000;
            let b = maj * 1_000_000 + min * 1000 + pat + 1;
            let v = Version::parse(&format!("{maj}.{min}.{pat}+{b}")).unwrap();
            assert_eq!(expected_build(&v).unwrap(), b as u32);
            let wrong = Version::parse(&format!("{maj}.{min}.{pat}+{}", b + 1)).unwrap();
            assert!(expected_build(&wrong).is_err());
            let pre = Version::parse(&format!("{maj}.{min}.{pat}-rc.1+{b}")).unwrap();
            assert!(expected_build(&pre).is_err());
        }
    }
}

/// 这项安装测试只在指定的临时目录中运行。使用与产品相同的版本规则和 Tauri
/// 签名验证；不改系统安装位置，不把测试公钥或本地源编入产品。
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod install_test {
    use super::*;
    use std::{env, fs, path::PathBuf};
    use tauri_plugin_updater::UpdaterExt;

    #[test]
    #[ignore = "需要临时旧安装和带版本签名的实际更新包"]
    fn installs_verified_upgrade_and_rejects_tampered_payload() {
        let file = |name| fs::read_to_string(env::var(name).unwrap()).unwrap();
        let installed: Version = env::var("SHUKU_TEST_OLD_VERSION").unwrap().parse().unwrap();
        let target = env::var("SHUKU_TEST_TARGET").unwrap();
        let path = PathBuf::from(env::var_os("SHUKU_TEST_OLD_EXECUTABLE").unwrap());
        let payload = fs::read(env::var_os("SHUKU_TEST_PAYLOAD").unwrap()).unwrap();
        let manifest: Value = serde_json::from_str(&file("SHUKU_TEST_MANIFEST")).unwrap();
        let version: Version = manifest["version"].as_str().unwrap().parse().unwrap();
        assert!(is_newer(&installed, &version));
        assert!(!is_newer(&version, &installed));
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().plugins.0.insert(
            "updater".into(),
            serde_json::json!({"pubkey":file("SHUKU_TEST_PUBLIC_KEY").trim()}),
        );
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .unwrap();
        let updater = app
            .updater_builder()
            .target(target)
            .endpoints(vec![Url::parse(Channel::Nightly.endpoint()).unwrap()])
            .unwrap()
            .executable_path(&path)
            .version_comparator(move |_, release| is_newer(&installed, &release.version))
            .build()
            .unwrap();
        let update = updater.restore_update(manifest).unwrap().unwrap();
        let mut corrupt = payload.clone();
        corrupt[0] ^= 1;
        let old = fs::read(&path).unwrap();
        assert!(update.install(&corrupt).is_err());
        assert_eq!(fs::read(&path).unwrap(), old);
        update.install(&payload).unwrap();
        assert_ne!(fs::read(&path).unwrap(), old);
    }
}
