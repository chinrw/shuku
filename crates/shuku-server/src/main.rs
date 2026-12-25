use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use shuku_server::{
    App, Config, DEFAULT_UPSCALE_CPU_THREADS, DEFAULT_UPSCALE_CPU_TILE, DEFAULT_UPSCALE_GPU,
    DEFAULT_UPSCALE_MAX_EDGE, DEFAULT_UPSCALE_MODEL, DEFAULT_UPSCALE_TILE, DEFAULT_UPSCALE_TIMEOUT,
    TokenStore, UpscaleConfig, UpscaleMode, validate_upscale_cpu_threads,
    validate_upscale_max_edge, validate_upscale_model, validate_upscale_tile,
};
use std::{net::SocketAddr, path::PathBuf};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Parser)]
#[command(name = "shuku", about = "扫描和阅读本地漫画归档")]
struct Cli {
    #[arg(
        long,
        env = "SHUKU_CONTENT_DIR",
        global = true,
        help = "归档内容目录（只在删除书时写入，可以只读挂载）"
    )]
    content_dir: Option<PathBuf>,
    #[arg(
        long,
        env = "SHUKU_DATA_DIR",
        global = true,
        help = "SQLite 和缓存目录"
    )]
    data_dir: Option<PathBuf>,
    #[arg(
        long,
        env = "SHUKU_WEB_DIR",
        global = true,
        default_value = "web/build",
        help = "网页端构建目录"
    )]
    web_dir: PathBuf,
    #[arg(
        long,
        env = "SHUKU_LISTEN",
        global = true,
        default_value = "0.0.0.0:3002",
        help = "HTTP 监听地址"
    )]
    listen: SocketAddr,
    #[arg(
        long,
        env = "SHUKU_SETTINGS",
        global = true,
        help = "启动时套用的设置文件（JSON），写了的字段覆盖控制台里的值"
    )]
    settings: Option<PathBuf>,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_BIN",
        global = true,
        help = "外部 GPU 2x 漫画超分可执行文件路径（例如 realesrgan-ncnn-vulkan）；与 --upscale-cpu-bin 任设其一即启用按需超分"
    )]
    upscale_bin: Option<PathBuf>,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_CPU_BIN",
        global = true,
        help = "外部 CPU 2x 漫画超分可执行文件路径（例如 shuku-upscale-cpu）；可单独使用或与 GPU 组成混合池"
    )]
    upscale_cpu_bin: Option<PathBuf>,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_MODE",
        global = true,
        help = "超分算力模式（gpu / cpu / hybrid）；省略时保留控制台保存的设置"
    )]
    upscale_mode: Option<UpscaleMode>,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_GPU",
        global = true,
        default_value_t = DEFAULT_UPSCALE_GPU,
        help = "超分使用的 Vulkan GPU 编号"
    )]
    upscale_gpu: u32,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_TILE",
        global = true,
        default_value_t = DEFAULT_UPSCALE_TILE,
        value_parser = parse_upscale_tile,
        help = "GPU 超分分块边长（64–512）"
    )]
    upscale_tile: u32,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_CPU_TILE",
        global = true,
        default_value_t = DEFAULT_UPSCALE_CPU_TILE,
        value_parser = parse_upscale_tile,
        help = "CPU 超分分块边长（64–512）"
    )]
    upscale_cpu_tile: u32,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_CPU_THREADS",
        global = true,
        default_value_t = DEFAULT_UPSCALE_CPU_THREADS,
        value_parser = parse_upscale_cpu_threads,
        help = "CPU 超分使用的推理线程数（1–64）"
    )]
    upscale_cpu_threads: u32,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_MAX_EDGE",
        global = true,
        default_value_t = DEFAULT_UPSCALE_MAX_EDGE,
        value_parser = parse_upscale_max_edge,
        help = "仅对长边不超过该像素的页面启用超分（256–8192）"
    )]
    upscale_max_edge: u32,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_MODEL",
        global = true,
        default_value = DEFAULT_UPSCALE_MODEL,
        value_parser = validate_upscale_model,
        help = "传给超分程序的模型名"
    )]
    upscale_model: String,
    #[arg(
        long,
        env = "SHUKU_UPSCALE_MODELS_DIR",
        global = true,
        help = "自定义超分模型目录（传给超分程序的 -m）"
    )]
    upscale_models_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

fn parse_upscale_tile(raw: &str) -> std::result::Result<u32, String> {
    let val: u32 = raw.parse().map_err(|_| "必须是 64 到 512 之间的整数")?;
    validate_upscale_tile(val)
}

fn parse_upscale_cpu_threads(raw: &str) -> std::result::Result<u32, String> {
    let val: u32 = raw.parse().map_err(|_| "必须是 1 到 64 之间的整数")?;
    validate_upscale_cpu_threads(val)
}

fn parse_upscale_max_edge(raw: &str) -> std::result::Result<u32, String> {
    let val: u32 = raw.parse().map_err(|_| "必须是 256 到 8192 之间的整数")?;
    validate_upscale_max_edge(val)
}

#[derive(Subcommand)]
enum Command {
    /// 扫描内容目录并更新数据库，不启动 HTTP 服务。
    Scan,
    /// 管理设备令牌。服务运行时也可以用，新建和吊销马上生效。
    #[command(subcommand)]
    Token(TokenCommand),
}

#[derive(Subcommand)]
enum TokenCommand {
    /// 新建令牌并打印出来。令牌只显示这一次。
    Create {
        /// 设备名，例如“客厅 iPad”或“Claude”。
        name: String,
    },
    /// 列出全部令牌（不含令牌本身）。
    List,
    /// 吊销令牌。
    Revoke {
        /// `list` 里显示的 ID。
        id: i64,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // 终端照常输出，同时把最近的日志留给控制台的日志页。
    tracing_subscriber::registry()
        .with(
            // 日志写 stderr，stdout 留给命令的输出，例如 `token create` 打印的令牌。
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .with_target(false),
        )
        .with(shuku_server::log_layer())
        .with(tracing_subscriber::filter::LevelFilter::INFO)
        .try_init()
        .map_err(|error| anyhow::anyhow!(error))?;
    let data_dir = cli
        .data_dir
        .context("请设置 --data-dir 或 SHUKU_DATA_DIR")?;
    if let Some(Command::Token(command)) = cli.command {
        // 令牌命令直接读写 SQLite，不加载书库内存快照，毫秒级返回。
        let mut store = TokenStore::open(&data_dir)?;
        return token_command(&mut store, command);
    }
    let upscale =
        (cli.upscale_bin.is_some() || cli.upscale_cpu_bin.is_some()).then_some(UpscaleConfig {
            bin: cli.upscale_bin,
            cpu_bin: cli.upscale_cpu_bin,
            gpu: cli.upscale_gpu,
            tile: cli.upscale_tile,
            cpu_tile: cli.upscale_cpu_tile,
            cpu_threads: cli.upscale_cpu_threads,
            max_edge: cli.upscale_max_edge,
            model: cli.upscale_model,
            models_dir: cli.upscale_models_dir,
            timeout: DEFAULT_UPSCALE_TIMEOUT,
        });
    let config = Config {
        content_dir: cli
            .content_dir
            .context("请设置 --content-dir 或 SHUKU_CONTENT_DIR")?,
        data_dir,
        web_dir: cli.web_dir,
        listen: cli.listen,
        upscale,
    };
    let app = App::open(config).await?;
    if let Some(path) = &cli.settings {
        app.apply_settings_file(path)
            .with_context(|| format!("套用设置文件 {} 失败", path.display()))?;
    }
    if let Some(mode) = cli.upscale_mode {
        app.set_upscale_mode(mode)
            .with_context(|| format!("套用超分模式 {} 失败", mode.as_str()))?;
    }
    if matches!(cli.command, Some(Command::Scan)) {
        let report = app.scan().await;
        app.shutdown().await;
        let report = report?;
        anyhow::ensure!(
            report.failed == 0,
            "{} 个文件扫描失败，详情见日志",
            report.failed
        );
        return Ok(());
    }
    let startup_claimed = app.claim_scan();
    app.sync_watcher();
    let listener = tokio::net::TcpListener::bind(cli.listen).await?;
    tracing::info!(listen = %listener.local_addr()?, "HTTP 服务已启动");
    app.spawn_scheduler();
    app.spawn_translation_updater();
    let background = app.clone();
    tokio::spawn(async move {
        let scanned = if startup_claimed {
            background.scan_claimed().await
        } else {
            background.scan().await
        };
        background.spawn_metadata_worker();
        if let Err(error) = scanned {
            tracing::error!(%error, "启动扫描失败");
            return;
        }
        // 扫描先把新文件和变化的文件入库，再补算它们的完整指纹。
        if let Err(error) = background.hash_contents().await {
            tracing::error!(%error, "计算完整指纹失败");
        }
    });
    let stopper = app.clone();
    let serve = axum::serve(listener, app.router())
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            stopper.stop();
        })
        .await;
    app.shutdown().await;
    serve?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "等待 SIGINT 信号失败");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "监听 SIGTERM 信号失败");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

fn token_command(store: &mut TokenStore, command: TokenCommand) -> Result<()> {
    match command {
        TokenCommand::Create { name } => {
            let (record, token) = store.create(&name)?;
            println!("{token}");
            eprintln!(
                "已为“{}”新建令牌（ID {}），只显示这一次。",
                record.name, record.id
            );
        }
        TokenCommand::List => {
            for token in store.list()? {
                let used = token.last_used_at.map_or("从未使用".to_owned(), |ms| {
                    let at = std::time::UNIX_EPOCH
                        + std::time::Duration::from_millis(u64::try_from(ms).unwrap_or(0));
                    format!("最近使用 {}", httpdate::fmt_http_date(at))
                });
                println!("{}\t{}\t{used}", token.id, token.name);
            }
        }
        TokenCommand::Revoke { id } => {
            store.revoke(id)?;
            eprintln!("已吊销令牌 {id}");
        }
    }
    Ok(())
}
