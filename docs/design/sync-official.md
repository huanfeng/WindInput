# 官方同步（客户端设计）

官方同步是 `data-sync.md` 的又一种存储后端：同步格式、加密、合并都不变，存储换成清风账号下的托管空间。
本文只描述客户端的行为与它调用的接口；服务端不在本仓。

## 1. 设置与凭据

- `backend = {"type": "official", "account_id": "<账号 ID>", "account": "<掩码邮箱>"}`，登录后由客户端写入。`account_id` 稳定、非机密，作为「换没换存储」的指纹（`backend_fingerprint` / `library_id`）；`account` 只用于显示（如 `a***@example.com`）。
- 设备令牌存本机机密存储（与 WebDAV / S3 的密码同一槽位），**不进配置文本**：令牌按设备签发，可在账号中心吊销。
- API 根地址编进客户端（`https://api.windinput.com`），环境变量 `WIND_SYNC_API` 可覆盖（测试用，只接受 https 或本机回环的 http，其余忽略）。授权服务器元数据里的端点同样须是 https（或回环 http），且换码与设备码端点要与 API 同主机。
- 配置文本（`sync-config-link.md` §1.1.1）：带 `type`、`account_id`、`account` 与同步密钥，不带令牌；导入后进入登录步骤，登录的账号与 `account_id` 不同则拒绝（「配置文本属于另一个账号」），相同再照常核对密钥、确认身份。

## 2. 登录

标准 OAuth 2.0 公开客户端，地址从 `GET /.well-known/oauth-authorization-server` 取，不硬编码授权页。

- **浏览器授权（首选）**：授权码 + PKCE（S256）。
  - 桌面：同步进程在 `127.0.0.1` 随机端口监听 `/callback`，设置端打开授权页；收到授权码后同步进程换令牌并写入机密存储。监听 5 分钟超时，可取消。
  - 安卓：Custom Tab 打开授权页，回跳 `com.windinput.ime:/oauth/callback`。
  - 请求带设备名与平台，授权页据此显示。
- **设备码（兜底）**：浏览器打不开、回环被拦或用户主动选择时使用。界面显示 `user_code` 与 `verification_uri`，同步进程按 `interval` 轮询，`slow_down` 时加 5 秒，过期提示重新获取。
- 退出登录 / 清除同步配置：先 `DELETE /v1/oauth/token` 吊销本机令牌（失败不阻塞），再删本地令牌。存储换出官方账号、导入配置文本替换了令牌时，被换下的令牌同样在后台吊销。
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

- **批量签名**：`Backend` 增加可选的 `wants_prepare()`（默认否）与 `prepare(&[PlannedOp])`（默认空实现），官方后端两者都实现。引擎在拉取缓存未命中的设备清单前、动作循环推进到尚未预签的 blob 时（每次只签接下来一批，免得大批下载中途签名过期）、每批上传 blob 前调用；只有 `wants_prepare` 的后端才按批密封上传，其余逐份密封。官方后端一次签一批（每批 ≤ 100）并缓存 URL，put / get 先查缓存。存储回 403（URL 过期或签名不符）时重签一次，仍 403 归 `Transient`。
- `md5` 为上传字节（密文）的 MD5，上传时也带 `Content-MD5` 头。

## 4. 错误

`/v1/sync/*` 的错误体为 `{"error":{"code","message",…}}`，`used`、`quota`、`retry_after` 在 `error` 对象里（`rate_limited` 另带 `Retry-After` 头）。OAuth 的 token 与设备码端点按 RFC 回 `{error, error_description}`，请求体为 `application/x-www-form-urlencoded`，`client_id` 为 `windinput`。`usage.state` 为 `active` / `read_only` / `none`（未开通）/ `purged`。

| 服务端错误码 | 客户端 |
|---|---|
| `unauthorized` | `BackendError::Auth`：停在错误态，提示「登录已失效，请重新登录」 |
| `quota_exceeded` | `BackendError::Quota`（新增）：可重试，退避直接取上限（30 分钟）；状态写「云端空间已满」 |
| `read_only` | `BackendError::Quota`：状态写「官方同步已到期，云端数据只读」并带删除日期 |
| `rate_limited` | `retry_after` 不超过 10 秒则原地等一次再试，其余归 `Transient` 走常规退避（见 §7.2） |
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

## 7. 接口细节

客户端与服务端须一致的细节。改了任一侧，回头同步另一侧。

### 7.1 存储

- **键**：`Backend` 收到的完整键原样传，客户端不增不减；服务端返回的键与传入的逐字相同。官方后端从不写、也不列 `.wind-sync-probe`。
- **list**：`GET /v1/sync/list?prefix=&after=` → `{"objects":[{key, size, modified}], "next": "<键或空串>"}`。`prefix` 须以 `windinput-sync/v1/` 开头，不符时客户端本地报 `Fatal`、不发请求；`next` 非空时原样作下一页的 `after`，单页条数由服务端定。
- **stat**：`GET /v1/sync/stat?key=` → `{key, size, modified}`；不存在回 404、`code = not_found`，客户端返回 `Ok(None)`。
- **delete**：`POST /v1/sync/delete`，一次一个键 `{"keys":[key]}`；键不存在也算成功。
- **签名**：`POST /v1/sync/sign`，请求 `{"items":[…]}`，项为 `{op:"get", key}` 或 `{op:"put", key, size, md5}`（`size` 为密文长度，`md5` 为密文 MD5 的带填充标准 base64）；响应 `{"items":[{url, method, headers, expires_at}]}`，顺序与请求一致，每批 ≤ 100 项。
  - put 的 `headers` 总带 `Content-MD5`（也可能带 `Content-Length`）；直传时除 `Content-Length`（HTTP 库按正文长度自带）外原样带上，客户端不自己再加。get 的 `headers` 可能为空，同样原样带。
  - 客户端按 `(操作, 键[, md5])` 缓存签名，`expires_at` 前 30 秒视为失效；直传失败的签名不再复用。
  - 空间已满、账号只读在**签名阶段**就回 403（`quota_exceeded` / `read_only`），整批失败；只含 get 的批次在只读期照常放行。
- **直传**：存储回 403 时清缓存、重签一次，仍 403 归 `Transient`（不归 `Auth`）；get 回 404 即不存在；400 / 408 / 429 / 5xx 归 `Transient`；其余归 `Fatal`。
- **usage**：`GET /v1/sync/usage` → `{used, quota, state, expires_at, purge_at, manage_url}`；`state` 取 `active` / `read_only` / `purged` / `none`（未开通、从未试用）。
- **时间字段**（`expires_at` / `purge_at` / `modified`）：服务端给 RFC 3339 UTC 字符串（`Z` 结尾），客户端也接受 unix 秒整数；可能为 `null`。
- 带正文的业务请求一律 `Content-Type: application/json`。

### 7.2 业务接口的错误

`/v1/sync/*` 与 `/v1/account/me` 的错误体为嵌套形态 `{"error":{"code","message",…}}`，`used` / `quota` / `retry_after` 在 `error` 对象里（OAuth 端点的平铺形态另行解析，不混用）。客户端先按 `code`，认不出的再按状态码：

| 条件 | 客户端 |
|---|---|
| `unauthorized`，或状态码 401 | `Auth`，文案「登录已失效，请重新登录」 |
| `quota_exceeded` / `read_only` | `Quota(Full)` / `Quota(ReadOnly)` |
| `rate_limited`，或状态码 429 | 先取 error 对象里的 `retry_after`（秒），没有再取 `Retry-After` 头；不超过 10 秒则等这么久再试一次，更长、没给或再次被限流归 `Transient`，交给退避 |
| `not_found` | stat 返回 `Ok(None)`，delete 视为成功 |
| `invalid_key` / `too_large` / `bad_request` | `Fatal` |
| `client_outdated`（426） | 「需要更新」停止态，见 `sync-format-compat.md` §9 |
| `devices_outdated`（仅 `POST /v1/sync/level`） | 本轮不升级远端级别 |
| 其余：5xx 或体不是上述 JSON | `Transient` |
| 其余 4xx（如 `forbidden`、`bad_content_type`） | `Fatal` |

所有 `/v1/sync/*` 端点（sign / list / stat / delete / usage）都可能回 `rate_limited`。

### 7.3 登录（OAuth）

- **元数据**：`GET /.well-known/oauth-authorization-server`，取 `authorization_endpoint`（账号站点的页面，不一定在 API 域名下）、`token_endpoint`、`device_authorization_endpoint`。吊销固定为 API 上的 `DELETE /v1/oauth/token`。
- **公共参数**：`client_id = windinput`，`scope = sync`；授权页与设备码请求都带 `device_name` 与 `platform`（`windows` / `macos` / `linux` / `android`）。设备名去控制字符、trim 后为空时依次回退主机名、「本机」，按 64 字符截断（服务端同样截断）。
- **授权页地址**：`authorization_endpoint` 加查询参数 `response_type=code`、`client_id`、`redirect_uri`、`code_challenge`、`code_challenge_method=S256`、`state`、`scope`、`device_name`、`platform`。`code_verifier` 为 32 字节随机数的 base64url（无填充），`code_challenge` 为其 SHA-256 的 base64url；`state` 同样 32 字节随机。`redirect_uri` 逐字为 `http://127.0.0.1:<端口>/callback`（写 `127.0.0.1`，不用 `localhost`，端口无前导 0）或安卓的 `com.windinput.ime:/oauth/callback`，形态不对服务端回 400。
- **回跳**：成功带 `code` 与 `state`；用户拒绝带 `error=access_denied` 与 `state`。`state` 不符一律拒收。设备数已满不回跳（网页上提示），只会在令牌端点出现。
- **回环监听**：只认 `GET /callback`，其它路径回 404；`state` 不符、既无 `code` 也无 `error` 的请求回错误页并继续等，不算结束；单个连接读请求头最多 2 秒，期间照常响应取消。5 分钟超时，可取消，结束即释放端口。
- **令牌请求**：`POST token_endpoint`，`application/x-www-form-urlencoded`，字段按 RFC 6749 / 8628：
  - 授权码：`grant_type=authorization_code`、`code`、`redirect_uri`、`client_id`、`code_verifier`；
  - 设备码：`grant_type=urn:ietf:params:oauth:grant-type:device_code`、`device_code`、`client_id`。
  - 响应 `{access_token, token_type: "Bearer", scope, account_id}`；`account_id` 以此为准。
- **设备码请求**：`POST device_authorization_endpoint`（表单：`client_id`、`scope`、`device_name`、`platform`）→ `{device_code, user_code, verification_uri, interval, expires_in}`；`verification_uri_complete` 客户端不用。每次轮询前先等 `interval` 秒（缺省 5），单次请求超时 15 秒；网络错误、5xx 或响应不是 JSON 时间隔翻倍（上限 60 秒）继续；累计等待达到 `expires_in` 视为过期。
- **OAuth 错误**：token 与设备码端点按 RFC 平铺 `{error, error_description}`，HTTP 400（`server_error` 可能是 500）。

  | `error` | 客户端 |
  |---|---|
  | `authorization_pending` | 继续轮询 |
  | `slow_down` | 间隔加 5 秒后继续 |
  | `access_denied` | 「已取消授权」 |
  | `expired_token` | 「验证码已过期，请重新获取」 |
  | `device_limit` | 「设备数已满，请到账号中心移除不用的设备后重试」 |
  | `client_outdated` | 「请把清风输入法更新到最新版本后再登录」 |
  | 其余（`invalid_grant` / `invalid_request` / `server_error` …） | 显示 `error_description` |

- **`GET /v1/account/me`**（带令牌）→ `{"user":{"id","email"}}`。`user.id` 须等于令牌响应的 `account_id`，不符按服务端错误处理；`user.email` 由客户端打码：本地部分只留首字符，`alice@example.com` → `a***@example.com`，没有 `@` 或本地部分为空 → `***`。错误体为 §7.2 的嵌套形态。
- **版本上报**（0.136 起）：所有请求带 `X-Wind-Client`、`X-Wind-Format-Level` 头，授权页地址与设备码请求加 `client_version`、`format_level` 参数；
  升级远端格式级别走 `POST /v1/sync/level`。见 `sync-format-compat.md` §9。
- **吊销**：`DELETE /v1/oauth/token`（带令牌），超时 5 秒；回 401（令牌已失效）也算成功，其它失败只记日志、不阻塞退出登录。
