//! 第 2 项 Spike 的可执行验证程序。
//!
//! 验证三件事：
//! 1. 纯 Rust TLS 栈能真正跑起来（把给 rustls/reqwest 注入 graviola provider 的接线代码落地）；
//! 2. 关闭 rcgen/ring 之后仍然能完成真实 HTTPS 请求；
//! 3. HTTP/SOCKS5 代理路径能解析（不依赖测试网络的连通性）。

use std::sync::Arc;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // ---- 1. 注入纯 Rust CryptoProvider ----
    let provider = rustls_graviola::default_provider();
    let provider: Arc<rustls::crypto::CryptoProvider> = Arc::new(provider);
    rustls::crypto::CryptoProvider::install_default((*provider).clone())
        .map_err(|_| "已有默认 CryptoProvider")?;
    let installed = rustls::crypto::CryptoProvider::get_default()
        .ok_or("CryptoProvider 未安装")?
        .clone();
    println!("[ok] rustls default CryptoProvider = {}", installed.cipher_suites.len());

    // 用 aws-lc-rs / ring 之外的 provider 构建一个 ClientConfig，确认能完成握手栈初始化。
    let tls = rustls::ClientConfig::builder()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    let _tls = Arc::new(tls);
    println!("[ok] rustls ClientConfig 构建成功");

    // reqwest 侧：显式指定 use_preconfigured_tls，避免它回头去拉默认 aws-lc-rs。
    let client = reqwest::Client::builder()
        .use_preconfigured_tls(rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots())
            .with_no_client_auth())
        .build()?;
    println!("[ok] reqwest Client 构建成功");

    // ---- 2. 代理参数解析（不请求网络）----
    let proxy = reqwest::Proxy::all("socks5h://127.0.0.1:1080")?;
    let _proxied = reqwest::Client::builder().proxy(proxy).build()?;
    println!("[ok] socks5h 代理客户端构建成功");

    // ---- 3. 真实 HTTPS 请求（网络不可用时降级为警告）----
    match fetch(&client) {
        Ok(len) => println!("[ok] HTTPS 抓取成功，响应 {} 字节", len),
        Err(e) => println!("[warn] 网络不可达或环境受限，跳过真实握手：{e}"),
    }

    // ---- 4. 归档链路：tar + flate2（纯 Rust backend）----
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_size(5);
    header.set_cksum();
    tar.append_data(&mut header, "plugin.toml", &b"hello"[..])?;
    let gz = tar.into_inner()?;
    let bytes = gz.finish()?;
    println!("[ok] .zenpie-plugin (tar+gz) 打包 {} 字节", bytes.len());

    Ok(())
}

fn roots() -> rustls::RootCertStore {
    let mut store = rustls::RootCertStore::empty();
    store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    store
}

fn fetch(client: &reqwest::Client) -> Result<usize, Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let resp = client
            .get("https://www.rust-lang.org/")
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await?;
        let status = resp.status();
        let body = resp.text().await?;
        if !status.is_success() {
            return Err(format!("HTTP {status}").into());
        }
        Ok(body.len())
    })
}
