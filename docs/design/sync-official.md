# 官方同步（客户端设计）

官方同步是 `data-sync.md` 的又一种存储后端：同步格式、加密、合并都不变，存储换成清风账号下的托管空间。
本文只描述客户端的行为与它调用的接口；服务端不在本仓。

## 1. 设置与凭据

- `backend = {"type": "official", "account_id": "<账号 ID>", "account": "<掩码邮箱>"}`，登录后由客户端写入。`account_id` 稳定、非机密，作为「换没换存储」的指纹（`backend_fingerprint` / `library_id`）；`account` 只用于显示（如 `a***@example.com`）。
- 设备令牌存本机机密存储（与 WebDAV / S3 的密码同一槽位），**不进配置文本**：令牌按设备签发，可在账号中心吊销。
- API 根地址编进客户端（`https://api.windinput.com`），环境变量 `WIND_SYNC_API` 可覆盖（测试用）。
- 配置文本（`sync-config-link.md` §1.1.1）：带 `type`、`account_id`、`account` 与同步密钥，不带令牌；导入后进入登录步骤，登录的账号与 `account_id` 不同则拒绝（「配置文本属于另一个账号」），相同再照常核对密钥、确认身份。

## 2. 登录

标准 OAuth 2.0 公开客户端，地址从 `GET /.well-known/oauth-authorization-server` 取，不硬编码授权页。

- **浏览器授权（首选）**：授权码 + PKCE（S256）。
  - 桌面：同步进程在 `127.0.0.1` 随机端口监听 `/callback`，设置端打开授权页；收到授权码后同步进程换令牌并写入机密存储。监听 5 分钟超时，可取消。
  - 安卓：Custom Tab 打开授权页，回跳 `com.windinput.ime:/oauth/callback`。
  - 请求带设备名与平台，授权页据此显示。
- **设备码（兜底）**：浏览器打不开、回环被拦或用户主动选择时使用。界面显示 `user_code` 与 `verification_uri`，同步进程按 `interval` 轮询，`slow_down` 时加 5 秒，过期提示重新获取。
- 退出登录 / 清除同步配置：先 `DELETE /v1/oauth/token` 吊销本机令牌（失败不阻塞），再删本地令牌。
- 授权被拒的错误：`device_limit`（设备数已满，提示到账号中心移除旧设备）、`access_denied`（用户取消）。

## 3. 存储操作

官方后端实现 `Backend`。键原样传给服务端（即 `Backend` 收到的完整键，如 `windinput-sync/v1/blobs/<id>`）；list 的前缀须以 `windinput-sync/v1/` 开头。

| 操作 | 方式 |
|---|---|
| list | `GET /v1/sync/list?prefix=&after=`，翻页直到 `next` 为空 |
| （签名请求与响应） | `POST /v1/sync/sign {items:[…]}` → `{items:[…]}`，每批 ≤ 100 |
| stat | `GET /v1/sync/stat?key=`，不存在回 404 `not_found` |
| delete | `POST /v1/sync/delete {keys}` |
| put | `POST /v1/sync/sign` 申报 `{op:"put", key, size, md5}`，拿到 `{url, method, headers}` 后直接上传，原样带上 `headers` |
| get | 同上申报 `{op:"get", key}`；存储回 404 即不存在 |
| usage | `GET /v1/sync/usage` → `{used, quota, state, expires_at, purge_at, manage_url}`，填 `ProviderUsage{used, available: quota-used, quota}` |

- **批量签名**：`Backend` 增加可选的 `prepare(&[PlannedOp])`（默认空实现）。引擎在上传 blob 前、拉取 blob 前调用；官方后端一次签一批（每批 ≤ 100）并缓存 URL，put / get 先查缓存。存储回 403（URL 过期或签名不符）时重签一次，仍 403 归 `Transient`。
- `md5` 为上传字节（密文）的 MD5，上传时也带 `Content-MD5` 头。

## 4. 错误

`/v1/sync/*` 的错误体为 `{"error":{"code","message",…}}`，`used`、`quota`、`retry_after` 在 `error` 对象里（`rate_limited` 另带 `Retry-After` 头）。OAuth 的 token 与设备码端点按 RFC 回 `{error, error_description}`，请求体为 `application/x-www-form-urlencoded`，`client_id` 为 `windinput`。`usage.state` 为 `active` / `read_only` / `none`（未开通）/ `purged`。

| 服务端错误码 | 客户端 |
|---|---|
| `unauthorized` | `BackendError::Auth`：停在错误态，提示「登录已失效，请重新登录」 |
| `quota_exceeded` | `BackendError::Quota`（新增）：可重试，退避直接取上限（30 分钟）；状态写「云端空间已满」 |
| `read_only` | `BackendError::Quota`：状态写「官方同步已到期，云端数据只读」并带删除日期 |
| `rate_limited` | `Transient`，按 `retry_after` |
| `invalid_key` / `too_large` / `bad_request` | `Fatal`（客户端单文件上限 64 MiB，服务端按此留余量，正常不会出现） |

扩容或续费后，下一次重试自动恢复，不需要用户操作。

## 5. 回收

官方后端用量 ≥ 90%，或上一轮因 `quota_exceeded` 失败（状态库记标志），**下一轮开始时**先回收「任一设备最新两代清单都不引用、且超过 1 小时」的 blob（平时是 7 天、在整轮成功后）。1 小时给其它设备「先传 blob、后写清单」留窗口。失败轮的流程不变。

## 5.1 只读期

`usage.state = read_only` 时同步轮只拉取、写本地，不上传、不写设备信息，不算失败；状态显示只读与删除日期。`usage.state` 不是 `active`（如已清除、未开通）时同样只拉取。官方后端的 `test_connection` 不写探测对象（改为取 `usage` 并列一次），因此只读期新设备仍可登录加入、取回数据。

## 6. 界面

- **设置端**：同步向导第一步「类型选择」加「官方同步」。选中后登录（浏览器授权，旁边有「用验证码登录」）→ 远端有库则粘贴同步密钥加入，无库则创建 → 确认身份。存储卡显示账号掩码、「已用 / 总容量」、到期日期，只读与满额时显示原因；「账号中心」按钮打开 `usage` 返回的 `manage_url`。
- **安卓**：同样的向导步骤。
- 状态里的 `quota`、到期、删除日期都从 `usage` 取，客户端不写死套餐数值。
