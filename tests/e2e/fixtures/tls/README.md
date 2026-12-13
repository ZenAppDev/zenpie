# 测试用 TLS 夹具

只给 `tests/e2e` 的 E2E-LOADER-006 用（自签 CA 握手、HTTP / SOCKS5 代理连通）。**不得用于任何真实服务。**

- `ca.pem`：自签的测试根 CA，EC P-256，有效期 100 年。CA 私钥生成后就丢弃了，无法再签发新证书。
- `server.pem` / `server.key.pem`：由这个 CA 签发的服务端证书，SAN 是 `localhost` 和 `127.0.0.1`。

生成时用的 openssl 命令在提交历史里。证书过期，或者需要新的 SAN 时，整套重建一次即可。
