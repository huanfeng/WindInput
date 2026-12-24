# 从 Linux 发版：流程与检查点

> **状态（2026-09-13）**：**全流程已在 Linux 上端到端跑通一次**（v0.121.2，CI run
> 34735825809），从四仓打 tag 一直到签名产物上传 Release、摘掉未签名横幅。本文命令
> 均为实跑verbatim，非纸面翻译。

开发主力迁到 Linux 后，`scripts/release.ps1` 跑不了了（它是 PowerShell，且 `sign-draft`
段要调 `dev.ps1`）。本文记录在 Linux 上完成一次发版的完整序列。

> **已固化为 `scripts/release.sh`**（2026-09-19）。日常发版走脚本：
>
> ```bash
> ./scripts/release.sh                         # 直接跑 = 交互菜单（版本号已算好摆在菜单里）
> ./scripts/release.sh check                   # 第 4 节
> ./scripts/release.sh push <版本|patch|minor>  # 第 5 节（重发同一个号加 --force）
> ./scripts/release.sh wait                    # 第 6 节
> ./scripts/release.sh sign-draft              # 第 7–8 节（含上传与端到端校验）
> ./scripts/release.sh auto-sign               # 第 6–8 节连做：等 CI 再自动签名上传（挂机）
> ./scripts/release.sh upload                  # 只上传：签名已出但上传失败时的恢复路径
> ```
>
> 菜单里「发布 Patch / Minor」的基准取 **远端最新 tag 与 `docs/VERSION` 的较大者** ——
> 与 `release.ps1` 的 `Show-Menu` 同一套算法，两台机器对同一个仓库必须算出同一个下一版号。
>
> **本文不是脚本的使用说明，而是它每一步的判据来源**：脚本把命令固化了，但「为什么
> 是这个顺序」「这一步要盯哪几行输出」仍然只写在这里。改脚本前先读对应章节；下面各节
> 的「检查点」凡是脚本没法自动判的（如 `sign 8s` 的三段签名、`unstage` 的两行 `→`），
> 脚本会把编译机输出原样透传出来，仍然要人眼过。

---

## 0. 本文的占位变量

下面所有命令里的 `$BUILD_HOST` / `$BUILD_ROOT` 都来自 **`scripts/build.local`**
（gitignore，模板见 `build.local.example`）—— 机器地址属于各人的环境，不入库。

```bash
cd ~/develop/windinput/WindInput
source scripts/build.local                 # 提供 WIND_BUILD_REMOTE / WIND_BUILD_ROOT
BUILD_HOST="$WIND_BUILD_REMOTE"            # 形如 user@host
BUILD_ROOT="$WIND_BUILD_ROOT"              # 编译机上的仓根，形如 X:/path/WindInput
```

---

## 1. 三机分工与不可替代性

| 机器 | 角色 | 不可替代的原因 |
|---|---|---|
| Linux（本机） | 代码、git、触发 CI、上传 Release | 主力开发机 |
| 编译机（Windows） | **签名** | 云签名客户端与 `signtool` 只有 Windows 有 |
| GitHub CI | Windows + **macOS** 产物 | **macOS `.pkg` 只能在 `macos-14` runner 上产**（通用二进制 arm64+x86_64） |

⚠️ **CI 不能跳过**。VM 能编译能签名，看起来可以绕过 CI 直接出包 —— 但那样**拿不到 macOS
包**。发版是 Windows + macOS 两套产物，缺一不可 —— 「发布包静默少组件」是踩过的坑
（macOS pkg 曾整版缺设置 app，全程无报错）。

签名只覆盖 **Windows 的 8 个资产**（x64 4 个 + ARM64 4 个）：

```
WindInput-Setup-<版本>.exe          + .sha256
WindInput-Portable-<版本>.zip       + .sha256
WindInput-Setup-<版本>-arm64.exe    + .sha256     ← ARM64 独立包，见 windows-arm64.md
WindInput-Portable-<版本>-arm64.zip + .sha256
```

macOS 的 `.pkg` 由 CI 直接传进 Release，**不经过本流程**。

---

## 2. 四仓的推送顺序（顺序错了会静默发出错误的包）

| 仓 | 打 tag | 说明 |
|---|---|---|
| `wind-setting` | ✓ | |
| `wind-portable` | ✓ | |
| `wind-installer` | ✓ | |
| **`WindInput`** | ✓ | **永远最后推** |

★ **为什么主仓最后**：推 `WindInput` 的 `v*` tag 会**立刻**触发 `.github/workflows/release.yml`，
而该 workflow 用 `actions/checkout` 拉附属仓时**没有指定 ref**，取的是它们默认分支的最新
提交。附属仓没先到位，CI 就会拿旧代码构建出错误的发布包 —— 且全程不报错。

---

## 3. 版本号：tag 是唯一真源

`release.yml` 在 tag 触发时执行 `V="${GITHUB_REF_NAME#v}"` 并写入 `docs/VERSION`，**CI 完全
以 tag 名为准**。`docs/VERSION` 只用于两处：本地 `dev.ps1`/`dev.sh` 构建，以及
`workflow_dispatch` 手动触发时的开发占位版本。

⇒ **发版不需要为改版本号单独提交 commit**，bump 只是选一个新 tag 名。

⚠️ 但 **`unstage` 有版本硬校验**（`stage.json` 的版本 vs 本机 `docs/VERSION`），所以签名段
之前必须把执行签名那台机器的 `docs/VERSION` 对齐到 tag 版本。这是那步唯一会静默出坏包的
地方，被刻意拦死了 —— 详见 [code-signing.md](code-signing.md) 4.1。

---

## 4. 发版前置检查

**✅ 以下各项均可在 Linux 上执行。**

```bash
cd ~/develop/windinput

# 1. 四仓都在目标分支、工作区干净、无未推送提交
for r in wind-setting wind-portable wind-installer WindInput; do
    printf '%-16s %s\n' "$r" "$(git -C $r status --short --branch | head -1)"
    git -C $r status --short | grep -q . && echo "    ⚠️ 工作区有改动"
done

# 2. gh 已登录
gh auth status

# 3. VM 可达
ssh "$BUILD_HOST" 'pwsh -NoProfile -Command "whoami"'
```

**检查点**：

- 每个仓都应是 `## main...origin/main`，**没有 `[ahead N]`**。有 `ahead` 说明有未推送提交 ——
  ⚠️ **先确认那些提交是不是你的**。本工作区常有并发会话，把别人未完成的工作 tag 进发版是
  不可逆的。
- ⛔ `repo sync` 之后会停在**游离 HEAD**，此时绝不能发版。先 `git status -sb` 确认在分支上。

### ★ 时序：先开签名会话，再打 tag

签名会话有 **2 小时**时限，CI 约 **20 分钟**。正确顺序是**先在 VM 桌面登录会话**，再触发
发版 —— 等 CI 跑完时会话仍在有效期内。

```bash
# 人工：在 VM 桌面打开签名客户端，手机二次验证登录
# 然后从 Linux 确认会话真的可用：
ssh "$BUILD_HOST" "pwsh -NoProfile -Command \"Set-Location '\$BUILD_ROOT'; .\\scripts\\sign.ps1 -Status\""
```

**检查点**：输出应有 `会话     : 可用`。

⚠️ **`HasPrivateKey=True` 不是判据** —— 云签名私钥在服务商 HSM 里，会话没建立时这个属性
照样是 True。只有 `-Status` 报「可用」或真签出一个文件才算数。

---

## 5. 打 tag 与推送

**✅ 已实测**（v0.121.2）。

```bash
cd ~/develop/windinput
V=0.121.3                      # 新版本号，不带 v
BR=main

# 1. 三个附属仓：打 tag 并推
for r in wind-setting wind-portable wind-installer; do
    git -C $r tag -a "v$V" -m "v$V" || { echo "$r tag 失败"; break; }
    git -C $r push origin $BR
    git -C $r push origin "v$V"
done

# 2. 主仓最后（推 tag 会立刻触发 CI）
git -C WindInput push origin $BR
git -C WindInput tag -a "v$V" -m "v$V"
git -C WindInput push origin "v$V"
```

**检查点**：

- 附属仓的 tag **必须在主仓 tag 之前**到达远端（见第 2 节）。
- 推完主仓 tag 后 CI 应在 1 分钟内起来：
  `gh run list --workflow release.yml --limit 3 -R huanfeng/WindInput`

⚠️ 仓库可能装有 **pre-push hook**（各仓可能会跑 clippy + 全量测试），推送会变慢。
`release.ps1` 对此有专门处理，手工推时耐心等即可，别用 `--no-verify` 绕过。

---

## 6. 等 CI

**✅ 已实测**（v0.121.2，CI 约 17 分钟）。

```bash
cd ~/develop/windinput/WindInput
gh run list --workflow release.yml --branch "v$V" --limit 5
gh run watch <runId>           # 或轮询 gh run view <runId>
```

**检查点**：`build-windows` 与 `build-macos` **两个 job 都要成功**。CI 约 20 分钟。

产出的 artifact：

| artifact | 内容 | 用途 |
|---|---|---|
| `stage-windows` | `WindInput-Stage-<版本>.zip`（`build/` 散件 + 安装器三件套） | **签名段要用这个** |
| `stage-windows-arm64` | `WindInput-Stage-<版本>-arm64.zip`（`build_arm64/` 散件，stage.json 带 `arch`） | **ARM64 签名段要用这个**，见下面「ARM64 包」 |
| `dist-windows` / `dist-windows-arm64` | CI 自己打的未签名 Setup/Portable | 不用，会被签名版覆盖 |
| `dist-macos` | `.pkg` + `.sha256` | CI 直传 Release，不经本流程 |

⚠️ **artifact 保留期 14 天**，过期只能重跑 CI。

---

## 7. 签名段：委托 VM

**✅ 已实测**（v0.121.2，含从 CI artifact 下载与回传）。

⚠️ **开工前先清空编译机的 `dist/`**。若之前在编译机上本地编译过同版本号，`dist\` 里会
躺着**同名**的 Setup/Portable —— 和 CI 版混在一起，签完根本分不清签的是哪一份。移进
`dist\_archive\<标记>\` 即可（只移不删）：

```bash
ssh "$BUILD_HOST" "pwsh -NoProfile -Command \"
  \$d='$BUILD_ROOT/dist'; \$a=Join-Path \$d ('_archive/pre-release-'+(Get-Date -Format 'MMdd-HHmm'))
  New-Item -ItemType Directory \$a -Force | Out-Null
  Get-ChildItem \$d -File | Where-Object { \$_.Name -match '^WindInput(Dev)?-(Setup|Portable|Stage)-' } |
      Move-Item -Destination \$a -Force
\""
```

```bash
cd ~/develop/windinput/WindInput
TMP=$(mktemp -d)

# 1. 找到本次 tag 的 run，拉中转产物
RUN=$(gh run list --workflow release.yml --branch "v$V" --limit 10 \
        --json databaseId,conclusion -q '[.[]|select(.conclusion=="success")][0].databaseId')
gh run download "$RUN" --name stage-windows --dir "$TMP"
ls -la "$TMP"/WindInput-Stage-*.zip

# 2. 传到 VM
scp "$TMP"/WindInput-Stage-*.zip "$BUILD_HOST":"$BUILD_ROOT/dist/"

# 3. 对齐 VM 的 docs/VERSION（unstage 的硬校验要它等于 tag 版本）
printf '%s\n' "$V" > /tmp/VERSION
scp /tmp/VERSION "$BUILD_HOST":"$BUILD_ROOT/docs/VERSION"

# 4. 对齐 VM 的打包脚本与清单基底（sign 9s 在 VM 上重新生成清单并打包，旧脚本会打出旧内容，
#    而签名、验签都照样通过）。release.sh 会自动做这一步
for f in scripts/dev.ps1 scripts/sign.ps1 scripts/pe_tool.py config/app.toml; do
    git show "v$V:$f" > /tmp/sync.tmp && scp /tmp/sync.tmp "$BUILD_HOST":"$BUILD_ROOT/$f"
done
git -C ../wind-installer show "v$V:scripts/pack.ps1" > /tmp/sync.tmp &&
    scp /tmp/sync.tmp "$BUILD_HOST":"$(dirname "$BUILD_ROOT")/wind-installer/scripts/pack.ps1"
```

⚠️ **同步 VERSION 必须用 `scp`，别拼 PowerShell 写文件** —— bash 单引号里的 `\"` 和 `''`
会原样传过去，实测连踩两次转义坑。

★ **一切要在 VM 上跑的 PowerShell，都写成本地脚本再 `scp` 过去执行**，不要往
`ssh '...'` 里塞多层引号 —— bash 的单/双引号与 PowerShell 的转义叠在一起极易出错，
且错法是「悄悄传了个字面量过去」，不报错。

```bash
# 4. VM 上还原 + 签名 + 验签
cat > /tmp/do-sign.ps1 <<PS1
\$ErrorActionPreference = "Stop"
Set-Location "$BUILD_ROOT"
.\scripts\dev.ps1 unstage ".\dist\WindInput-Stage-$V.zip"; if (\$LASTEXITCODE) { exit 1 }
.\scripts\dev.ps1 sign 8s;                                   if (\$LASTEXITCODE) { exit 1 }
.\scripts\dev.ps1 sign 9s;                                   if (\$LASTEXITCODE) { exit 1 }
.\scripts\dev.ps1 verify-sign;                               if (\$LASTEXITCODE) { exit 1 }
PS1
scp /tmp/do-sign.ps1 "$BUILD_HOST":"$BUILD_ROOT/../do-sign.ps1"
ssh "$BUILD_HOST" "pwsh -NoProfile -File '$BUILD_ROOT/../do-sign.ps1'"

# 5. 回传 4 个签名资产
scp "$BUILD_HOST":"$BUILD_ROOT/dist/WindInput-Setup-$V.exe*" dist/
scp "$BUILD_HOST":"$BUILD_ROOT/dist/WindInput-Portable-$V.zip*" dist/
```

**检查点（逐条都要看，脚本报「完成」不算数）**：

1. `unstage` 打印 **两行** `→ ...`：`build\` 和 `target\release (安装器三件套)`。只有第一行
   说明三件套没还原，`pack.ps1` 会现编。
2. `sign 8s` 应出现 **三段签名**：`5 个文件` → `1 个文件`(uninstall.exe) → `1 个文件`(Setup.exe)。
   **共 8 次配额**，不是 7 次。
3. `sign 9s` 应报 `0 个已签, 5 个跳过` —— 按签名者指纹识别为已签，不重复扣配额。跳过数
   不是 5 就要查。
4. `verify-sign` exit 0。⚠️ 它**扫 `dist\` 顶层且不递归**，历史遗留的未签名旧包会把退出码
   拖成 1；把旧包移进 `dist\_archive\` 即可。
5. ⚠️ **`verify-sign` 验不到便携包内部和时间戳**。zip 签不了（Authenticode 只认 PE），
   它绿了只代表 `Setup.exe` 没问题。便携包要单独验：

同样写成脚本传过去：

```bash
cat > /tmp/verify-portable.ps1 <<PS1
\$ErrorActionPreference = "Stop"
\$st = (Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin" -Recurse -Filter signtool.exe |
         Where-Object { \$_.FullName -match "\\x64\\" } | Sort-Object FullName -Descending)[0].FullName
\$tmp = Join-Path \$env:TEMP "wind-verify-portable"
if (Test-Path \$tmp) { Remove-Item \$tmp -Recurse -Force }
Expand-Archive "$BUILD_ROOT/dist/WindInput-Portable-$V.zip" \$tmp -Force
Get-ChildItem \$tmp -Recurse -File | Where-Object { \$_.Extension -in @(".exe",".dll") } | ForEach-Object {
    \$o  = & \$st verify /pa /v \$_.FullName 2>&1
    \$ts = (\$o | Where-Object { \$_ -match "timestamped" }) -replace ".*timestamped:\s*", ""
    "{0,-20} {1}" -f \$_.Name, \$(if (\$ts) { "时间戳 " + \$ts.Trim() } else { "★无时间戳★" })
}
Remove-Item \$tmp -Recurse -Force
PS1
scp /tmp/verify-portable.ps1 "$BUILD_HOST":"$BUILD_ROOT/../verify-portable.ps1"
ssh "$BUILD_HOST" "pwsh -NoProfile -File '$BUILD_ROOT/../verify-portable.ps1'"
```

**检查点**：6 个 PE 每个都要有 `The signature is timestamped: ...`。
★ **时间戳不可省略** —— 没有它，签名会在证书到期当天集体失效，连早已发出去、用户机器上
装着的包也会一起变成「未知发布者」。

---

## 8. 上传 Release 并去掉未签名横幅

**✅ 已实测**（v0.121.2）。

```bash
cd ~/develop/windinput/WindInput
gh release upload "v$V" \
    "dist/WindInput-Setup-$V.exe" \
    "dist/WindInput-Setup-$V.exe.sha256" \
    "dist/WindInput-Portable-$V.zip" \
    "dist/WindInput-Portable-$V.zip.sha256" \
    --clobber

# 正文里 CI 加的未签名横幅要摘掉
gh release view "v$V" --json body -q .body > /tmp/body.md
python3 /tmp/strip-banner.py < /tmp/body.md > /tmp/body-clean.md
gh release edit "v$V" --notes-file /tmp/body-clean.md
```

`/tmp/strip-banner.py`：

```python
import sys, re
lines = re.split(r'\r?\n', sys.stdin.read())
start = next((i for i, l in enumerate(lines) if re.match(r'^>\s*\[!WARNING\]', l)), -1)
assert start >= 0, "没找到 WARNING 块"
end = start
while end + 1 < len(lines) and re.match(r'^>', lines[end + 1]):
    end += 1
# ★ 认特征串，不是「第一个 WARNING 块」
assert '未经代码签名' in "\n".join(lines[start:end + 1]), "特征串不匹配，拒绝删除"
while end + 1 < len(lines) and lines[end + 1].strip() == "":
    end += 1
kept = (lines[:start] if start else []) + (lines[end + 1:] if end + 1 < len(lines) else [])
print("\n".join(kept))
```

★ **判定必须认「未经代码签名」这个特征串，不能认「第一个 `[!WARNING]` 块」**。正文后面
还有两条给用户看的 `⚠️` 提示（SmartScreen 信誉积累、macOS 未公证的打开方式），认错了
就会把它们一起删掉。`release.ps1` 的 `Remove-UnsignedBanner` 就是这么防的。

**检查点**：改完确认 `未经代码签名` 出现 0 次，同时 `下载量积累起来的信誉` 与
`未经 Apple 公证` 两句**仍在**。

⚠️ **只覆盖草稿 Release**。覆盖**已发布**的 Release 会让已下载用户的 sha256 对不上，且
`release-published.yml` 早已按旧文件同步到 R2、那边的 `latest.json` 也指向旧 hash。
`release.ps1` 对此默认拒绝，要 `-Force` 才继续 —— 手工操作时请自行守住这条。

**检查点**：`gh release view "v$V"` 确认 4 个 Windows 资产 + macOS `.pkg` 齐全。
⚠️ 少组件是静默的，数一遍。

### 端到端验证：把文件真下回来验

上传成功不等于挂上去的就是签名版 —— 真下回来比对才算数：

```bash
D=$(mktemp -d)
gh release download "v$V" --pattern "WindInput-Setup-$V.exe" --dir "$D"
gh release download "v$V" --pattern "WindInput-Portable-$V.zip" --dir "$D"
for f in "WindInput-Setup-$V.exe" "WindInput-Portable-$V.zip"; do
    r=$(sha256sum "$D/$f" | cut -d' ' -f1); l=$(sha256sum "dist/$f" | cut -d' ' -f1)
    [ "$r" = "$l" ] && echo "  OK  $f" || echo "  ✗ $f 与本地签名版不一致!"
done
```

★ **Linux 侧也能独立验签，不必依赖 signtool**：直接读 PE 的**证书表**（第 5 个数据
目录），`size > 0` 即带签名。抽查便携包内每个 PE 尤其顺手 —— 解包后对每个 exe/dll：

```python
import struct, pathlib
for p in sorted(pathlib.Path("解包目录").rglob("*")):
    if p.suffix.lower() not in (".exe", ".dll"): continue
    b = p.read_bytes()
    opt = struct.unpack_from("<I", b, 0x3C)[0] + 24
    magic = struct.unpack_from("<H", b, opt)[0]
    dd = opt + (112 if magic == 0x20b else 96)     # PE32+ 与 PE32 的数据目录起点不同
    rva, size = struct.unpack_from("<II", b, dd + 4 * 8)
    print(p.name, size, "有签名" if size > 0 else "裸的")
```

⚠️ 它只证明「证书表非空」，证明不了签名有效、也看不出有无时间戳 —— 那两样仍要在
Windows 侧 `signtool verify /pa /v`（见第 7 节）。两者互补，别拿这个替代那个。

### ARM64 包（`-arm64`，与 x64 同一次会话里做）

`release.sh sign-draft` / `release.ps1 sign-draft` 已自动带上 ARM64；手工做时在 x64 的 `verify-sign` **之前**加：

```powershell
.\scripts\dev.ps1 -Arch arm64 unstage ".\dist\WindInput-Stage-$V-arm64.zip"   # 还原到 build_arm64\；stage.json 的 arch 必须是 arm64
.\scripts\dev.ps1 -Arch arm64 sign 8s    # 签 PE → 打包 → 签外壳 → 出 latest-arm64.json 片段
.\scripts\dev.ps1 -Arch arm64 sign 9s
```

ARM64 专有的检查点（脚本已自动判，手工做时要自己看）：

1. `sign 8s` 签 build_arm64 前后 `pe_tool.py` 各跑一次：签名前记指纹、签名后核对 **只有校验和与证书变了**。
   不过就是转发器 `wind_tsf.dll` 的 ARM64X 结构（`.a64xrm` 节、动态重定位）被动了 —— x64 宿主会静默加载失败，
   `signtool verify` 与证书表非空**都看不出来**，所以这一步不可省。
2. 云签名**多耗一份配额**：ARM64 的 PE、卸载器、Setup.exe 与 x64 的是不同文件，不共享签名（`sign 9s` 对已签 PE 仍按指纹跳过）。
3. 便携包内部要再核一遍：`python3 scripts/pe_tool.py check-package <解压后的顶层目录> --require-signed`
   （架构按文件名约定：`wind_tsf.dll` ARM64X、`wind_tsf_arm64` ARM64、`wind_tsf_x64` x64、`wind_tsf_x86` x86、其余 ARM64；
   `release.sh` 的 `verify_portable_contents` 对 `*-arm64.zip` 自动做，`release.ps1` 同）。
4. 时间戳验证对两个便携包都做（`remote_verify_timestamps` 遍历两个 zip）。
5. 来源标记 `dist/.origin-<版本>.json` 多记 `armSetupSha256`：`upload` 恢复路径据此决定要不要带 ARM64 的 4 个资产，
   并核对 dist/ 里那份 ARM64 安装包仍是本次签出来的。

⚠️ **签名后 ARM64X 转发器是否仍能被 x64 / ARM64 宿主正常加载，只有真机能证**（`pe_tool` 只证明字节没被动）。
发版前在 ARM64 靶机上装一次签名版、用 x64 宿主（如 32/64 位记事本）打字验证。

---

## 9. 失败恢复

| 情况 | 处理 |
|---|---|
| 签名产物已出、上传失败 | **别重跑签名段**（会重新拉产物、重签一遍，白扣 8 次配额）。产物就在 VM 的 `dist\`，回传后直接 `gh release upload --clobber` 补传 |
| 会话在 CI 跑完前过期 | 重新登录会话，从第 7 节开始即可，前面的 tag/CI 不用重来 |
| artifact 过期（>14 天） | 只能重跑 CI：`gh run rerun <runId>` |
| 附属仓 tag 顺序推错了 | 删远端 tag 重推代价高；更稳的是**换一个新版本号重发**，tag 是廉价的 |

---

## 10. 三者的对应关系

| `release.ps1`（Windows） | `release.sh`（Linux） | 本文 |
|---|---|---|
| `status` / `check` | `status` / `check` | 第 4 节 |
| `patch` / `minor` | `push <版本｜patch｜minor>` | 第 5 节 |
| （等 CI） | `wait` | 第 6 节 |
| `sign-draft` | `sign-draft` | 第 7–8 节 |
| （无：那边上传失败可直接重跑） | `upload` | 第 8 节 |
| `auto-sign` / `-AutoSign` | `auto-sign` | 第 6–8 节连做 |

**两侧为什么不能合成一个。** `release.ps1 sign-draft` 从头到尾在一台 Windows 上跑，
因为签名与 `gh` 都在本机；Linux 这侧这两样分处两机，故按能力劈开：

| 步骤 | 在哪跑 | 为什么只能在那儿 |
|---|---|---|
| 拉 CI 中转产物、上传 Release、改正文、端到端校验 | Linux | 编译机上没装 `gh`，装了就要在那台机器上再放一份 GitHub 凭据 |
| `unstage` → `sign 8s`/`9s` → `verify-sign` → 时间戳验证 | 编译机 | 云签名客户端与 `signtool` 只有 Windows 有 |

⚠️ **代价：签名段的编排因此在 `release.ps1` 与 `release.sh` 各有一份。** 改
`Invoke-SignDraft` 时要同步 `do_sign_draft`，尤其是「签名夹在打包中间、不能对成品补签
外壳」与「摘横幅认特征串」这两条 —— 错了都不报错。

`release.sh` 调编译机走的是 `dev.sh` 那条通道（`lib/remote-build.sh` 的 `rbuild_ps`）：
脚本经 UTF-16LE+base64 以 `-EncodedCommand` 传入，第 7 节那个「多层引号静默传成字面量」
的坑因此不再需要靠「写成本地脚本再 `scp`」来绕。它还会占用与 `remote-build.ps1` 同一个
锁文件，所以签名期间编译机上的构建会排队而不是对撞。

人工不可消除的只剩一步：**在编译机桌面登录签名会话**（手机二次验证 + GUI 客户端，
2 小时时限）。其余全部已自动化。

### `sign-draft` 无条件重签，不复用 `dist/` 里的现成产物

走到签名段就是要出一版能发的包，8 次云签名配额是它应付的成本。**不要**为省配额加
「`dist/` 里已有该版本产物就跳过」——踩过两次，两次的错法不同：

| 现成产物是什么 | 后果 | 验签能不能拦住 |
|---|---|---|
| 本机 dev 构建留下的同名 exe | 传上去是**未签名**包 | 能（证书表为空） |
| **上一轮**签好的同版本号产物 | 传上去是**旧代码**编的包 | **不能**——它真的签过 |

第二种是 09-20 实测到的：09-19 17:43 签的 Windows 产物在次日重发时被原样上传，而同一个
Release 上的 macOS `.pkg` 来自当天新 CI——两个平台的产物出自不同代码，而验签、时间戳、
连「把文件真下回来比对 sha256」都过了（比的是本地那份旧的），**所有护栏全绿、零报错**。

重发同一个版本号时文件名一模一样，**「文件在不在」「签没签」都不是有效判据，只有「来自
哪次构建」是**。

（`sign 9s` 对已签 PE 按指纹跳过是另一回事——那是 `dev.ps1` 内部的去重，不重复扣配额，保留。）

★ **上传前一律验签 + 校验来源**。`upload` 是「签好了、只是没传上去」的恢复路径，它拿的是
`dist/` 里的现成文件，所以两道都要过：读 PE 证书表确认签过，再比对 `dist/.origin-<版本>.json`
里记的 run 号与 `Setup.exe` 的 sha256，确认那批确实是本次构建签的。

### 重发同一个版本号：`push <版本> --force`

CI 挂了、或临门又改了一点时用。三条护栏：

1. **已发布的 Release 拒绝重发** —— 覆盖已发布版本的 tag = 同一个号先后指向两份代码，
   已下载用户手上那份与仓库对不上，R2 的 `latest.json` 仍按旧 hash 分发，事后连「这个版本
   到底是哪份代码」都无从追溯。只有草稿（或该号还没有 Release）才放行。
2. **tag 已指向本轮 HEAD 的仓跳过** —— 那种「覆盖」只是换个 tagger 时间戳，引用一个字节
   都不变，不值得冒一次 force push 的险。
3. **主仓 tag 没动时明说「不会产生新的 release.yml run」** —— 这是第 2 条的代价：推 tag 才
   触发 CI，跳过了就不触发。不点破的话会让人干等一个永远不会出现的 run，改为提示去
   `gh run rerun`。

相关：[code-signing.md](code-signing.md)（签名原理、五个接线点、4.3 签名机迁到编译机）

---

## 11. 测试版（beta）：发布、撤回与恢复

设计与契约见 [beta-channel.md](beta-channel.md)。发布主流程（第 5–8 节）与正式版相同，版本号写 `x.y.z-beta.N`；下面只列差异。

### 发布前

- **先把 beta 通道的分支合进 main**。`release-published.yml` 的合并脚本是运行时从 `main` 稀疏检出的（老 tag 补同步也用它），main 上没有 `--beta-fragment` 等动作时，beta 发布、撤回、以及「已挂着 beta 时发正式版」都会失败。首个 beta 和任何真实 tag 的联调都要在合并之后。
- `release.sh` / `release.ps1` 在 `push` 前校验：预发布基号 `x.y.z` 必须**严格大于**最新正式 tag（远端 tag 取非预发布最大者），否则报错退出。正式版与「beta 转正」不经此检查。

### 检查点（beta 与正式版不同的几处）

| 环节 | 判据 |
|---|---|
| Release | 勾 pre-release（`release.yml` 按版本号带 `-` 自动勾）；正文用 beta 变体写（release-notes skill），含升级前备份、回退须知、已知问题 |
| R2 | `sync-to-r2` 走 beta 模式：`latest*.json` 顶层不动，只多一个 `beta`；R2 只留「当前正式版 + 当前 beta」两套包 |
| 文档站 | notify-docs 要等 `sync-to-r2` 成功才发；文档仓只更新 `data/latest*.json` 的 `beta`，不写 `releases.json`，更新记录页与版本徽章不出现 beta |
| 包管理器 | winget / Scoop 跳过，不动 |
| 下载页 | 测试版区块只在 Windows 下显示；mac / Linux 用户只能在应用内「接收测试版」升级 |

不要为 beta 在 WindInputSite 的 `mirrors.ts` 登记镜像：`latestVersion` 会把基号更高的 beta 当成「最新版」，`beta.10` 与 `beta.2` 还按字符串比；`release-mirror` 本就跳过预发布。

### 撤回坏 beta

一条命令走完下面三步：`./scripts/release.sh withdraw-beta 0.136.0-beta.2`（菜单 `w`；只接受预发布，目标 Release 若是正式版则拒绝）。它会在改回草稿前确认，最后等文档仓撤回 PR 合并，没等到时打印重发命令。手动做时按顺序：

1. **先把 GitHub 上那个预发布删除或改回草稿**。下一步删掉 R2 上的包后，下载网关会回落 GitHub 的同名资产；而文档站那份 `latest*.json` 要等 PR 合并 + 部署才清掉 `beta`，这段时间里客户端仍会看到该 beta，Release 还在就能照样下到装上。先删 Release，这个窗口里下载只会失败。不删的话，之后文档仓被显式触发同步该 tag 时也会从 Release 重新组装出这个 beta。
2. 再跑撤回：

   ```bash
   gh workflow run release-published.yml -f tag=v0.136.0-beta.2 -f withdraw_beta=true
   ```

   它清掉 R2 三份 `latest*.json` 里 `beta` 恰为该 tag 的那份（对不上的平台不动并告警；全部对不上则报错退出，免得误撤新发的 beta）、删该 beta 的包，并以 `{tag, withdraw_beta: true}` 通知文档仓清掉站点那份 `latest*.json` 的 `beta`。winget / Scoop 不受影响。
3. 确认文档仓的撤回 PR 已合并（共用分支的风险见下一节）。

已升上来的用户不会被降级，只是不再收到它；他们停在该版本，等下一个 beta / 正式版。

### 并发与恢复

- `sync-to-r2` 的 concurrency 组 `r2-update-manifest` 保证 `latest*.json` 的「读 → 改 → 写」串行：最多一个在跑、一个排队，**第三个入队会取消排队中的那个**。某次正式版 / beta 同步被取消，或读 R2 现行清单出错（非「键不存在」）而失败时，用 `gh workflow run release-published.yml -f tag=<tag> -f r2_only=true` 补跑（`r2_only` 不通知文档仓；beta 补跑后按下一条重跑文档仓同步）。
- 文档仓同步 PR 的分支 `auto/sync-changelog` 是共用的：beta 或撤回的 PR 没合并时，另一次同步重置了该分支，改动会丢。发现文档站没出现 beta，就用 workflow_dispatch 带 beta tag 重跑文档仓的 `sync-changelog`；撤回丢了（站点仍挂着已撤回的 beta），撤回只认 `repository_dispatch`，重发一次即可：`gh api repos/<文档仓>/dispatches -f event_type=changelog-updated -f 'client_payload[tag]=v0.136.0-beta.2' -F 'client_payload[withdraw_beta]=true'`。
- 文档站是客户端先读的源，合并 + 部署比 R2 慢分钟到小时级，beta 对 opt-in 用户晚到可接受。
