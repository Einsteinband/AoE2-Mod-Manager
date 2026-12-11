#requires -Version 5.1
<#
  latest.json 生成 / 校验（R191）

  用途：从「正式签名构建」产物（NSIS 安装包 + 同名 .sig）生成 Tauri Updater 2.14.1 使用的静态清单，
  并在写入前后各做一次本地静态校验。publish.ps1 用 -Mode generate；单独复查已生成清单用 -Mode verify；
  只查「三处版本号一致」用 -Mode check。

  清单格式（取自 tauri-plugin-updater 2.14.1 源码 updater.rs 的 InnerRemoteRelease）：
    {
      "version":   "<semver，不带 v 前缀>",
      "notes":     "<可选更新说明，本脚本截断为 4000 字符摘要>",
      "pub_date":  "<RFC3339，例 2026-12-10T13:00:00Z>",
      "platforms": {
        "windows-x86_64": {
          "signature": "<.sig 文件原文：单行 base64>",
          "url":       "<GitHub Release 资产下载地址>"
        }
      }
    }
  signature 字段会被插件按 base64 解码成 minisign 签名盒文本，因此必须原样使用 .exe.sig 的整份文本
  （不重新计算、不截断、不换行包装）。

  安全边界：本脚本**不读取私钥、不读取口令、不做密码学验签**。
    - 签名真实性由应用内 R190 verifier（minisign + 公钥）运行时校验；
    - 这里只做「结构 + keyId 与应用公钥绑定 + 与版本号绑定 + 与资产名/URL 绑定」的静态校验，
      用于在发布前拦住「签错版本 / 拿错签名 / 传错资产」这类事故。

  失败一律以 [E_XXX] 代码开头，退出码 1（便于 publish.ps1 与测试断言）。

  用法：
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/update-manifest.ps1 -Mode check
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/update-manifest.ps1 -Mode generate
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/update-manifest.ps1 -Mode verify
    ... -Root <fixture 根> -Version 0.6.2 -NsisPath <exe> -SigPath <sig> -OutFile <json>
#>
param(
  [ValidateSet("check", "generate", "verify")]
  [string]$Mode = "generate",
  [string]$Root = "",
  [string]$Version = "",
  [string]$Repo = "Einsteinband/AoE2-Mod-Manager",
  [string]$NsisPath = "",
  [string]$SigPath = "",
  [string]$OutFile = "",
  [string]$NotesFile = "",
  [string]$PubDate = "",
  [string]$Tag = ""
)

$ErrorActionPreference = "Stop"

# R200：远端资产命名（含空格 -> 点号的历史映射）只在 scripts\publish-assets.ps1 里定义，
# 这里 dot-source 复用，避免清单 URL 与实际上传资产名再次漂移。
. (Join-Path $PSScriptRoot "publish-assets.ps1")
# R204：notes 只取 RELEASE_NOTES.md 中当前版本的一段（累计式档案不允许整份进入清单）
. (Join-Path $PSScriptRoot "release-notes.ps1")

function Write-Step {
  param([string]$Text)
  Write-Host "==> $Text" -ForegroundColor Cyan
}

function Fail {
  param([string]$Code, [string]$Text)
  Write-Host "[latest.json] 失败 [$Code]：$Text" -ForegroundColor Red
  exit 1
}

function Assert-File {
  param([string]$Path, [string]$Code, [string]$What)
  if ([string]::IsNullOrWhiteSpace($Path)) { Fail $Code "$What 路径为空" }
  if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { Fail $Code "$What 不存在：$Path" }
}

function Read-JsonFile {
  param([string]$Path, [string]$Code, [string]$What)
  Assert-File -Path $Path -Code $Code -What $What
  try {
    return Get-Content -LiteralPath $Path -Raw -Encoding UTF8 | ConvertFrom-Json
  } catch {
    Fail $Code "$What 不是合法 JSON：$Path（$($_.Exception.Message)）"
  }
}

function Get-CargoVersion {
  param([string]$Path)
  Assert-File -Path $Path -Code "E_VERSION_FILE" -What "src-tauri/Cargo.toml"
  $line = Select-String -LiteralPath $Path -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
  if (-not $line) { Fail "E_VERSION_FILE" "src-tauri/Cargo.toml 中找不到 package.version" }
  return $line.Matches[0].Groups[1].Value
}

# 版本号只认项目文件：三个文件必须一致，脚本里不写死任何版本
function Assert-VersionConsistency {
  param([string]$RootDir, [string]$Explicit)

  $pkg = Read-JsonFile -Path (Join-Path $RootDir "package.json") -Code "E_VERSION_FILE" -What "package.json"
  $conf = Read-JsonFile -Path (Join-Path $RootDir "src-tauri\tauri.conf.json") -Code "E_VERSION_FILE" -What "tauri.conf.json"
  $cargo = Get-CargoVersion -Path (Join-Path $RootDir "src-tauri\Cargo.toml")

  $versions = [ordered]@{
    "package.json"         = [string]$pkg.version
    "tauri.conf.json"      = [string]$conf.version
    "src-tauri/Cargo.toml" = [string]$cargo
  }
  $distinct = @($versions.Values | Select-Object -Unique)
  if ($distinct.Count -ne 1) {
    $detail = ($versions.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join "，"
    Fail "E_VERSION_MISMATCH" "三处版本号不一致：$detail"
  }
  $current = $distinct[0]
  if (-not [string]::IsNullOrWhiteSpace($Explicit) -and $Explicit -ne $current) {
    Fail "E_VERSION_MISMATCH" "显式指定的版本 $Explicit 与项目版本 $current 不一致"
  }
  return $current
}

function Assert-SemVer {
  param([string]$Value)
  if ($Value -match '^[vV]') { Fail "E_VERSION_INVALID" "版本号不允许带 v 前缀：$Value" }
  if ($Value -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$') {
    Fail "E_VERSION_INVALID" "版本号不是合法 SemVer：$Value"
  }
}

# 从 tauri.conf.json 读公钥（与插件运行时同一份），只用于 keyId 绑定校验
function Get-PubKeyBytes {
  param([string]$RootDir)
  $conf = Read-JsonFile -Path (Join-Path $RootDir "src-tauri\tauri.conf.json") -Code "E_PUBKEY" -What "tauri.conf.json"
  $b64 = $null
  if ($conf.plugins -and $conf.plugins.updater) { $b64 = [string]$conf.plugins.updater.pubkey }
  if ([string]::IsNullOrWhiteSpace($b64)) { Fail "E_PUBKEY" "tauri.conf.json 缺少 plugins.updater.pubkey" }

  try {
    $text = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($b64.Trim()))
  } catch {
    Fail "E_PUBKEY" "plugins.updater.pubkey 不是合法 base64"
  }
  $lines = @($text -split "`r?`n" | Where-Object { $_ -ne "" })
  if ($lines.Count -lt 2) { Fail "E_PUBKEY" "plugins.updater.pubkey 不是 minisign 公钥文本" }
  try {
    $raw = [Convert]::FromBase64String($lines[1].Trim())
  } catch {
    Fail "E_PUBKEY" "公钥第二行不是合法 base64"
  }
  # minisign 公钥 42 字节：2 字节算法 + 8 字节 keyId + 32 字节公钥
  if ($raw.Length -lt 10) { Fail "E_PUBKEY" "公钥长度异常（$($raw.Length) 字节）" }
  return , $raw
}

# 单行 base64 的 .sig → 4 行 minisign 签名盒文本
function Read-SignatureBox {
  param([string]$SigText, [string]$SigFile)

  $compact = ($SigText -replace '\s', '')
  if ([string]::IsNullOrWhiteSpace($compact)) { Fail "E_SIG_STRUCTURE" "签名文件为空：$SigFile" }

  try {
    $boxText = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($compact))
  } catch {
    Fail "E_SIG_STRUCTURE" "签名文件不是合法 base64（应为 .exe.sig 的整份文本）：$SigFile"
  }

  $lines = @($boxText -split "`r?`n")
  while ($lines.Count -gt 0 -and $lines[$lines.Count - 1] -eq "") {
    $lines = @($lines | Select-Object -First ($lines.Count - 1))
  }
  if ($lines.Count -lt 4) { Fail "E_SIG_STRUCTURE" "签名盒结构不完整（期望 4 行，实际 $($lines.Count) 行）：$SigFile" }
  if ($lines[0] -notmatch '^untrusted comment:') { Fail "E_SIG_STRUCTURE" "签名盒第 1 行缺少 untrusted comment：$SigFile" }
  if ($lines[2] -notmatch '^trusted comment:') { Fail "E_SIG_STRUCTURE" "签名盒第 3 行缺少 trusted comment：$SigFile" }

  try {
    $sigRaw = [Convert]::FromBase64String($lines[1].Trim())
  } catch {
    Fail "E_SIG_STRUCTURE" "签名盒第 2 行不是合法 base64：$SigFile"
  }
  # 74 字节：2 字节算法 + 8 字节 keyId + 64 字节签名
  if ($sigRaw.Length -lt 10) { Fail "E_SIG_STRUCTURE" "签名数据长度异常（$($sigRaw.Length) 字节）：$SigFile" }

  $trusted = $lines[2] -replace '^trusted comment:\s*', ''
  $signedVersion = $null
  foreach ($field in ($trusted -split "`t")) {
    if ($field -match '^version:(.+)$') { $signedVersion = $Matches[1].Trim(); break }
  }

  return [pscustomobject]@{
    Lines          = $lines
    KeyId          = $sigRaw[2..9]
    Version        = $signedVersion
    TrustedComment = $trusted
  }
}

# 签名必须来自 tauri.conf.json 里那把公钥（同 keyId），且必须是为当前版本签的
function Assert-SignatureBinding {
  param([string]$SigText, [string]$SigFile, [string]$ExpectedVersion, [byte[]]$PubKeyRaw)

  $box = Read-SignatureBox -SigText $SigText -SigFile $SigFile

  $sigKeyId = ($box.KeyId | ForEach-Object { $_.ToString("x2") }) -join ""
  $pubKeyId = (($PubKeyRaw[2..9]) | ForEach-Object { $_.ToString("x2") }) -join ""
  if ($sigKeyId -ne $pubKeyId) {
    Fail "E_SIG_KEYID" ("签名 keyId 与应用公钥不一致（sig=$sigKeyId / pubkey=$pubKeyId），" +
      "请确认 .sig 来自同一把签名密钥：$SigFile")
  }

  if ([string]::IsNullOrWhiteSpace($box.Version)) {
    Fail "E_SIG_VERSION" "签名 trusted comment 中没有 version 字段，无法满足 requireSignedVersion：$SigFile"
  }
  $signedVersion = $box.Version -replace '^[vV]', ''
  if ($signedVersion -ne $ExpectedVersion) {
    Fail "E_SIG_VERSION" "签名对应版本 ($signedVersion) 与清单版本 ($ExpectedVersion) 不一致：$SigFile"
  }

  return $box
}

function Get-EffectivePaths {
  param([string]$RootDir, [string]$Ver, [string]$Nsis, [string]$Sig, [string]$Out, [string]$Notes, [string]$TagOverride)

  # 远端资产名（GitHub 上传后的实际名字）：AoE2.Mod.Manager_<ver>_x64-setup.exe
  $assetName = Get-RemoteNsisAssetName -Version $Ver
  $sigName = Get-RemoteNsisSigAssetName -Version $Ver
  if ([string]::IsNullOrWhiteSpace($Nsis)) {
    $Nsis = Join-Path $RootDir ("src-tauri\target\release\bundle\nsis\release-assets\" + $assetName)
  }
  if ([string]::IsNullOrWhiteSpace($Sig)) { $Sig = Join-Path $RootDir ("src-tauri\target\release\bundle\nsis\release-assets\" + $sigName) }
  if ([string]::IsNullOrWhiteSpace($Out)) { $Out = Join-Path $RootDir "latest.json" }
  if ([string]::IsNullOrWhiteSpace($Notes)) { $Notes = Join-Path $RootDir "RELEASE_NOTES.md" }
  if ([string]::IsNullOrWhiteSpace($TagOverride)) { $TagOverride = "v$Ver" }

  return [pscustomobject]@{
    AssetName = $assetName
    SigName   = $sigName
    Nsis      = $Nsis
    Sig       = $Sig
    Out       = $Out
    Notes     = $Notes
    Tag       = $TagOverride
  }
}

function Build-ExpectedUrl {
  param([string]$RepoSlug, [string]$TagName, [string]$AssetName)
  # URL 必须与 GitHub 上真实存在的资产名逐字符对应（命名规则见 publish-assets.ps1）
  try {
    return (Build-RemoteAssetUrl -Repo $RepoSlug -Tag $TagName -AssetName $AssetName)
  } catch {
    Fail "E_REPO" $_.Exception.Message
  }
}

function Get-NotesText {
  param([string]$NotesPath, [string]$TagName, [string]$Version)
  # 清单每次检查都会被拉一遍；这里只放**当前版本**的说明并保留摘要长度。
  # R204：RELEASE_NOTES.md 是累计式档案，直接截取会把 v0.6.2 / v0.6.1 等历史段落
  # 一起塞进 latest.json.notes，应用内更新面板就会显示旧版本内容；因此必须先按版本取段。
  $limit = 4000
  $tail = "`n`n…（完整说明见 Release 页面）"
  if (Test-Path -LiteralPath $NotesPath -PathType Leaf) {
    $section = Get-ReleaseNotesSection -Path $NotesPath -Version $Version
    if (-not $section.Ok) {
      Fail "E_NOTES_SECTION" ("latest.json 的 notes 只能来自当前版本区段，但提取失败：" + $section.Error)
    }
    $text = ([string]$section.Text).Trim()
    if (-not [string]::IsNullOrWhiteSpace($text)) {
      if ($text.Length -gt $limit) { return $text.Substring(0, $limit) + $tail }
      return $text
    }
  }
  return "Release $TagName. Please download the assets below."
}

function Get-PubDateValue {
  param([string]$Explicit)
  $pattern = '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$'
  if (-not [string]::IsNullOrWhiteSpace($Explicit)) {
    if ($Explicit -notmatch $pattern) { Fail "E_PUBDATE" "pub_date 必须是 RFC3339（例 2026-12-10T13:00:00Z）：$Explicit" }
    return $Explicit
  }
  return [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
}

function Write-JsonNoBom {
  param([string]$Path, [string]$Json)
  $dir = Split-Path -Parent $Path
  if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
  # 必须无 BOM：serde_json 不接受 BOM 前缀
  $utf8 = New-Object System.Text.UTF8Encoding($false)
  [IO.File]::WriteAllText($Path, $Json, $utf8)
}

# 清单校验：任何一项不符都直接失败
function Test-Manifest {
  param(
    [string]$Path,
    [string]$ExpectedVersion,
    [string]$ExpectedUrl,
    [string]$ExpectedSig,
    [string]$SigFile
  )

  Assert-File -Path $Path -Code "E_MANIFEST_MISSING" -What "latest.json"
  $raw = Get-Content -LiteralPath $Path -Raw -Encoding UTF8
  if ([string]::IsNullOrWhiteSpace($raw)) { Fail "E_JSON_PARSE" "latest.json 为空：$Path" }

  try {
    $manifest = $raw | ConvertFrom-Json
  } catch {
    Fail "E_JSON_PARSE" "latest.json 不是合法 JSON：$($_.Exception.Message)"
  }

  foreach ($field in @("version", "pub_date", "platforms")) {
    if (-not ($manifest.PSObject.Properties.Name -contains $field)) { Fail "E_FIELD_MISSING" "latest.json 缺少必需字段：$field" }
  }

  $ver = [string]$manifest.version
  Assert-SemVer -Value $ver
  if ($ver -ne $ExpectedVersion) { Fail "E_VERSION_MISMATCH" "latest.json 版本 ($ver) 与项目版本 ($ExpectedVersion) 不一致" }

  $pubDate = [string]$manifest.pub_date
  if ($pubDate -notmatch '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$') {
    Fail "E_PUBDATE" "latest.json 的 pub_date 不是 RFC3339：$pubDate"
  }
  $parsed = [DateTimeOffset]::MinValue
  if (-not [DateTimeOffset]::TryParse($pubDate, [ref]$parsed)) {
    Fail "E_PUBDATE" "latest.json 的 pub_date 无法解析：$pubDate"
  }

  $platforms = $manifest.platforms
  if (-not $platforms) { Fail "E_PLATFORM" "latest.json 的 platforms 为空" }
  $platformNames = @($platforms.PSObject.Properties.Name)
  if ($platformNames.Count -ne 1 -or $platformNames[0] -ne "windows-x86_64") {
    Fail "E_PLATFORM" ("latest.json 的 platforms 必须且只能有 windows-x86_64，实际：" + ($platformNames -join ", "))
  }
  $entry = $platforms."windows-x86_64"

  foreach ($field in @("signature", "url")) {
    if (-not ($entry.PSObject.Properties.Name -contains $field)) { Fail "E_FIELD_MISSING" "platforms.windows-x86_64 缺少必需字段：$field" }
  }

  $url = [string]$entry.url
  if ($url -ne $ExpectedUrl) { Fail "E_URL_MISMATCH" "latest.json 的 url 与当前版本资产不对应：$url（期望 $ExpectedUrl）" }
  if ($url -match '^(file:|[A-Za-z]:\\|\\\\|\.\.?[\\/])') { Fail "E_URL_LOCAL" "latest.json 的 url 不能是本地路径：$url" }

  $sig = [string]$entry.signature
  if ($sig -ne $ExpectedSig) { Fail "E_SIG_CONTENT" "latest.json 的 signature 与 .sig 文件内容不一致：$SigFile" }

  if ($null -ne $manifest.notes -and $manifest.notes -isnot [string]) {
    Fail "E_FIELD_MISSING" "latest.json 的 notes 必须是字符串"
  }

  Write-Host "[latest.json] 校验通过：version=$ver platform=windows-x86_64 url=$url" -ForegroundColor DarkGray
  return $manifest
}

# ---------------- 主流程 ----------------

if ([string]::IsNullOrWhiteSpace($Root)) { $Root = Split-Path -Parent $PSScriptRoot }
$Root = (Resolve-Path -LiteralPath $Root).Path

Write-Step "模式：$Mode｜根目录：$Root"
$ver = Assert-VersionConsistency -RootDir $Root -Explicit $Version
Assert-SemVer -Value $ver
Write-Step "版本号（三处一致）：$ver"

if ($Mode -eq "check") {
  Write-Host "[latest.json] 版本一致性检查通过。" -ForegroundColor Green
  exit 0
}

$paths = Get-EffectivePaths -RootDir $Root -Ver $ver -Nsis $NsisPath -Sig $SigPath -Out $OutFile -Notes $NotesFile -TagOverride $Tag
$expectedUrl = Build-ExpectedUrl -RepoSlug $Repo -TagName $paths.Tag -AssetName $paths.AssetName

# 资产文件名必须与版本严格对应：防止「用 0.6.1 的安装包生成 0.6.2 的清单」
$actualName = Split-Path -Leaf $paths.Nsis
if ($actualName -ne $paths.AssetName) {
  Fail "E_EXE_NAME" "NSIS 安装包名与版本不匹配：期望 $($paths.AssetName)，实际 $actualName"
}
$actualSigName = Split-Path -Leaf $paths.Sig
if ($actualSigName -ne $paths.SigName) {
  Fail "E_SIG_NAME" "签名文件名与版本不匹配：期望 $($paths.SigName)，实际 $actualSigName"
}

Assert-File -Path $paths.Nsis -Code "E_EXE_MISSING" -What "NSIS 安装包"
Assert-File -Path $paths.Sig -Code "E_SIG_MISSING" -What "签名文件(.sig)"

$sigText = ((Get-Content -LiteralPath $paths.Sig -Raw -Encoding UTF8)).Trim()
$pubKeyRaw = Get-PubKeyBytes -RootDir $Root
$box = Assert-SignatureBinding -SigText $sigText -SigFile $paths.Sig -ExpectedVersion $ver -PubKeyRaw $pubKeyRaw
Write-Host ("[latest.json] 签名绑定通过：keyId=" +
  (($box.KeyId | ForEach-Object { $_.ToString("x2") }) -join "") +
  " signedVersion=" + $box.Version) -ForegroundColor DarkGray

if ($Mode -eq "verify") {
  Test-Manifest -Path $paths.Out -ExpectedVersion $ver -ExpectedUrl $expectedUrl -ExpectedSig $sigText -SigFile $paths.Sig | Out-Null
  Write-Host "[latest.json] 现有清单校验通过：$($paths.Out)" -ForegroundColor Green
  exit 0
}

# generate
$pubDate = Get-PubDateValue -Explicit $PubDate
$notes = Get-NotesText -NotesPath $paths.Notes -TagName $paths.Tag -Version $ver

$manifest = [ordered]@{
  version   = $ver
  notes     = $notes
  pub_date  = $pubDate
  platforms = [ordered]@{
    "windows-x86_64" = [ordered]@{
      signature = $sigText
      url       = $expectedUrl
    }
  }
}

$json = $manifest | ConvertTo-Json -Depth 8
Write-JsonNoBom -Path $paths.Out -Json $json

# 写完立刻回读校验（同一套规则，防止写出内容与内存不一致）
$written = Test-Manifest -Path $paths.Out -ExpectedVersion $ver -ExpectedUrl $expectedUrl -ExpectedSig $sigText -SigFile $paths.Sig
Write-Host "[latest.json] 已生成：$($paths.Out)" -ForegroundColor Green
Write-Host ("  资产：" + $paths.AssetName) -ForegroundColor DarkGray
Write-Host ("  签名：" + $paths.Sig + "（" + $sigText.Length + " 字符，内容不打印）") -ForegroundColor DarkGray
Write-Host ("  说明：" + $written.notes.Length + " 字符｜发布时间：" + $pubDate) -ForegroundColor DarkGray
exit 0
