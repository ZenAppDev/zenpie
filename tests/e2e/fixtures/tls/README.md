# 测试用 TLS 夹具

仅供 `tests/e2e` 的 E2E-LOADER-006（自签 CA 握手、HTTP / SOCKS5 代理连通）使用，**不得用于任何真实服务**。

- `ca.pem`：自签测试根 CA（EC P-256，有效期 100 年；CA 私钥生成后已丢弃，无法再签发新证书）
- `server.pem` / `server.key.pem`：由该 CA 签发的服务端证书，SAN 为 `localhost` 与 `127.0.0.1`

重新生成方法见提交历史中的 openssl 命令；证书过期或需要新的 SAN 时整体重建即可。
