#requires -Version 5.1
<#
  R191：update-manifest.ps1 的定向测试（不联网、不碰私钥、不写真实注册表/安装目录）。

  做法：为每个用例在临时目录造一套「假项目」：
    package.json / src-tauri/tauri.conf.json / src-tauri/Cargo.toml
    src-tauri/target/release/bundle/nsis/AoE2.Mod.Manager_<ver>_x64-setup.exe + .sig
  公钥与 .sig 都是**合成的**（算法标识 + 同一个 keyId + 全零签名），只验证结构、绑定与版本判定，
  不验证密码学真实性（那是应用内 R190 verifier 的职责）。

  用法：powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/test-update-manifest.ps1
  退出码：0 全部通过；1 有失败。
#>
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)   # scripts/tests -> 仓库根
$script = Join-Path $root "scripts\update-manifest.ps1"
if (-not (Test-Path -LiteralPath $script)) { throw "找不到被测脚本：$script" }

$work = Join-Path $env:TEMP ("r191-manifest-tests-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $work -Force | Out-Null

$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:passed = 0
$script:failed = 0

function Write-Case {
  param([string]$Name, [bool]$Ok, [string]$Detail)
  if ($Ok) {
    $script:passed++
    Write-Host ("  [PASS] " + $Name) -ForegroundColor Green
  } else {
    $script:failed++
    Write-Host ("  [FAIL] " + $Name + " -> " + $Detail) -ForegroundColor Red
  }
}

function New-KeyMaterial {
  param([byte]$Seed)
  $keyId = New-Object byte[] 8
  for ($i = 0; $i -lt 8; $i++) { $keyId[$i] = [byte](($Seed + $i * 17) % 256) }

  $pubRaw = New-Object byte[] 42
  $pubRaw[0] = 0x45; $pubRaw[1] = 0x64          # "Ed"
  [Array]::Copy($keyId, 0, $pubRaw, 2, 8)

  $pubText = "untrusted comment: minisign public key: " +
    (($keyId | ForEach-Object { $_.ToString("X2") }) -join "") + "`n" +
    [Convert]::ToBase64String($pubRaw) + "`n"
  return [pscustomobject]@{
    KeyId  = $keyId
    PubB64 = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($pubText))
  }
}

function New-SigText {
  param([byte[]]$KeyId, [string]$SignedVersion, [switch]$NoVersion)
  $sigRaw = New-Object byte[] 74
  $sigRaw[0] = 0x45; $sigRaw[1] = 0x64
  [Array]::Copy($KeyId, 0, $sigRaw, 2, 8)
  $globalRaw = New-Object byte[] 74

  if ($NoVersion) {
    $trusted = "timestamp:1700000000`tfile:payload"
  } else {
    $trusted = "timestamp:1700000000`tfile:payload`tversion:$SignedVersion"
  }
  $box = "untrusted comment: signature from tauri secret key`n" +
    [Convert]::ToBase64String($sigRaw) + "`n" +
    "trusted comment: $trusted" + "`n" +
    [Convert]::ToBase64String($globalRaw) + "`n"
  return [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($box))
}

function Write-Utf8 {
  param([string]$Path, [string]$Text)
  $dir = Split-Path -Parent $Path
  if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
  [IO.File]::WriteAllText($Path, $Text, $utf8NoBom)
}

function New-Fixture {
  param(
    [string]$Name,
    [string]$Version = "0.6.2",
    [string]$SignedVersion = "0.6.2",
    [string]$PackageVersion = "",
    [switch]$SkipSig,
    [switch]$SkipExe,
    [string]$ExeVersionOverride = "",
    [byte]$KeySeed = 7,
    [byte]$SigKeySeed = 0,
    [switch]$NoVersionInSig,
    [string]$NotesText = ""
  )

  $dir = Join-Path $work $Name
  New-Item -ItemType Directory -Path $dir -Force | Out-Null

  $key = New-KeyMaterial -Seed $KeySeed
  $sigKeyId = if ($SigKeySeed -ne 0) { (New-KeyMaterial -Seed $SigKeySeed).KeyId } else { $key.KeyId }

  $pkgVersion = if ($PackageVersion) { $PackageVersion } else { $Version }
  Write-Utf8 -Path (Join-Path $dir "package.json") -Text (@{
      name    = "fixture"
      version = $pkgVersion
    } | ConvertTo-Json -Depth 4)

  Write-Utf8 -Path (Join-Path $dir "src-tauri\tauri.conf.json") -Text (@{
      productName = "AoE2 Mod Manager"
      version     = $Version
      identifier  = "com.aoe2.modmanager"
      bundle      = @{ targets = @("nsis") }
      plugins     = @{ updater = @{ pubkey = $key.PubB64; requireSignedVersion = $true } }
    } | ConvertTo-Json -Depth 8)

  Write-Utf8 -Path (Join-Path $dir "src-tauri\Cargo.toml") -Text ("[package]`nname = `"fixture`"`nversion = `"$Version`"`n")

  # R204：默认造一份「带当前版本一级标题」的累计式更新日志，模拟仓库真实结构；
  # 显式传入 -NotesText 时按传入内容写（用于缺失版本 / 超长等场景）。
  $notesToWrite = if ($PSBoundParameters.ContainsKey("NotesText")) {
    $NotesText
  } else {
    "# v$Version - fixture`n`n## v$Version - What's New`n`n- item`n`n---`n`n# v0.0.1 - fixture history`n`n- old item`n"
  }
  if ($notesToWrite) { Write-Utf8 -Path (Join-Path $dir "RELEASE_NOTES.md") -Text $notesToWrite }

  $exeVersion = if ($ExeVersionOverride) { $ExeVersionOverride } else { $Version }
  $assetName = "AoE2.Mod.Manager_${exeVersion}_x64-setup.exe"
  $nsisDir = Join-Path $dir "src-tauri\target\release\bundle\nsis"
  $exePath = Join-Path $nsisDir $assetName
  $sigPath = "$exePath.sig"

  if (-not $SkipExe) {
    New-Item -ItemType Directory -Path $nsisDir -Force | Out-Null
    [IO.File]::WriteAllBytes($exePath, (New-Object byte[] 1024))
  }
  if (-not $SkipSig -and -not $SkipExe) {
    $sigText = New-SigText -KeyId $sigKeyId -SignedVersion $SignedVersion -NoVersion:$NoVersionInSig
    Write-Utf8 -Path $sigPath -Text $sigText
  } elseif (-not $SkipSig -and $SkipExe) {
    $sigText = New-SigText -KeyId $sigKeyId -SignedVersion $SignedVersion -NoVersion:$NoVersionInSig
    Write-Utf8 -Path $sigPath -Text $sigText
  }

  return [pscustomobject]@{
    Dir       = $dir
    Version   = $Version
    Exe       = $exePath
    Sig       = $sigPath
    Out       = (Join-Path $dir "latest.json")
    AssetName = $assetName
    SigText   = $sigText
  }
}

function Invoke-Manifest {
  param([string[]]$ScriptArgs)
  $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $script @ScriptArgs 2>&1
  return [pscustomobject]@{
    Code = $LASTEXITCODE
    Text = ($out | ForEach-Object { [string]$_ }) -join "`n"
  }
}

function New-Args {
  param($Fx, [string]$Mode)
  return @(
    "-Mode", $Mode,
    "-Root", $Fx.Dir,
    "-NsisPath", $Fx.Exe,
    "-SigPath", $Fx.Sig,
    "-OutFile", $Fx.Out
  )
}

Write-Host "== R191 latest.json 生成/校验定向测试 ==" -ForegroundColor Cyan
Write-Host "临时目录：$work" -ForegroundColor DarkGray

# ---------------- 1. 正常生成 ----------------
Write-Host "`n[1] 正常生成" -ForegroundColor Yellow
$fx = New-Fixture -Name "ok"
$r = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx -Mode "generate")
$ok = ($r.Code -eq 0) -and (Test-Path -LiteralPath $fx.Out)
Write-Case -Name "generate 退出码 0 且写出 latest.json" -Ok $ok -Detail $r.Text
if ($ok) {
  $m = Get-Content -LiteralPath $fx.Out -Raw -Encoding UTF8 | ConvertFrom-Json
  Write-Case -Name "version 与项目一致" -Ok ([string]$m.version -eq "0.6.2") -Detail ([string]$m.version)
  $plat = @($m.platforms.PSObject.Properties.Name)
  Write-Case -Name "platforms 只有 windows-x86_64" -Ok ($plat.Count -eq 1 -and $plat[0] -eq "windows-x86_64") -Detail ($plat -join ",")
  $expectUrl = "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/download/v0.6.2/" +
    [Uri]::EscapeDataString($fx.AssetName)
  Write-Case -Name "url 指向当前版本资产" -Ok ([string]$m.platforms."windows-x86_64".url -eq $expectUrl) -Detail ([string]$m.platforms."windows-x86_64".url)
  Write-Case -Name "signature 与 .sig 原文一致" -Ok ([string]$m.platforms."windows-x86_64".signature -eq $fx.SigText) -Detail "不一致"
  Write-Case -Name "pub_date 为 RFC3339 UTC" -Ok ([string]$m.pub_date -match '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$') -Detail ([string]$m.pub_date)

  $bytes = [IO.File]::ReadAllBytes($fx.Out)
  $hasBom = ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF)
  Write-Case -Name "latest.json 无 BOM（serde 要求）" -Ok (-not $hasBom) -Detail "含 BOM"

  $verify = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx -Mode "verify")
  Write-Case -Name "verify 复用同一份清单通过" -Ok ($verify.Code -eq 0) -Detail $verify.Text
}

# ---------------- 2. 版本号不一致 ----------------
Write-Host "`n[2] 版本号不一致" -ForegroundColor Yellow
$fx2 = New-Fixture -Name "ver-mismatch" -PackageVersion "0.6.3"
$r2 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx2 -Mode "generate")
Write-Case -Name "拒绝生成" -Ok ($r2.Code -eq 1 -and $r2.Text -match "E_VERSION_MISMATCH") -Detail $r2.Text
Write-Case -Name "未写出清单" -Ok (-not (Test-Path -LiteralPath $fx2.Out)) -Detail "不应存在的 latest.json 被创建"

# ---------------- 3. 版本号非法 ----------------
Write-Host "`n[3] 版本号非法（0.6）" -ForegroundColor Yellow
$fx3 = New-Fixture -Name "ver-invalid" -Version "0.6"
$r3 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx3 -Mode "generate")
Write-Case -Name "拒绝生成" -Ok ($r3.Code -eq 1 -and $r3.Text -match "E_VERSION_INVALID") -Detail $r3.Text

# ---------------- 4. 缺 .sig ----------------
Write-Host "`n[4] 缺少 .sig" -ForegroundColor Yellow
$fx4 = New-Fixture -Name "no-sig" -SkipSig
$r4 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx4 -Mode "generate")
Write-Case -Name "拒绝生成" -Ok ($r4.Code -eq 1 -and $r4.Text -match "E_SIG_MISSING") -Detail $r4.Text

# ---------------- 5. .sig 版本不符 ----------------
Write-Host "`n[5] 签名对应版本不符（签的是 0.5.0）" -ForegroundColor Yellow
$fx5 = New-Fixture -Name "sig-version" -SignedVersion "0.5.0"
$r5 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx5 -Mode "generate")
Write-Case -Name "拒绝生成" -Ok ($r5.Code -eq 1 -and $r5.Text -match "E_SIG_VERSION") -Detail $r5.Text

# ---------------- 6. .sig 无 version 字段 ----------------
Write-Host "`n[6] trusted comment 缺 version（requireSignedVersion 会拒装）" -ForegroundColor Yellow
$fx6 = New-Fixture -Name "sig-no-version" -NoVersionInSig
$r6 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx6 -Mode "generate")
Write-Case -Name "拒绝生成" -Ok ($r6.Code -eq 1 -and $r6.Text -match "E_SIG_VERSION") -Detail $r6.Text

# ---------------- 7. 缺 NSIS 安装包 ----------------
Write-Host "`n[7] 缺少 NSIS 安装包" -ForegroundColor Yellow
$fx7 = New-Fixture -Name "no-exe" -SkipExe
$r7 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx7 -Mode "generate")
Write-Case -Name "拒绝生成" -Ok ($r7.Code -eq 1 -and $r7.Text -match "E_EXE_MISSING") -Detail $r7.Text

# ---------------- 8. 安装包名与版本不匹配 ----------------
Write-Host "`n[8] 安装包名与版本不匹配（0.6.1 的包）" -ForegroundColor Yellow
$fx8 = New-Fixture -Name "exe-name" -ExeVersionOverride "0.6.1"
$r8 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx8 -Mode "generate")
Write-Case -Name "拒绝生成" -Ok ($r8.Code -eq 1 -and $r8.Text -match "E_EXE_NAME") -Detail $r8.Text

# ---------------- 9. 签名 keyId 与公钥不符 ----------------
Write-Host "`n[9] .sig 来自另一把密钥" -ForegroundColor Yellow
$fx9 = New-Fixture -Name "keyid" -SigKeySeed 42
$r9 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx9 -Mode "generate")
Write-Case -Name "拒绝生成" -Ok ($r9.Code -eq 1 -and $r9.Text -match "E_SIG_KEYID") -Detail $r9.Text

# ---------------- 10. 篡改清单：url ----------------
Write-Host "`n[10] 清单 url 被改到别的版本" -ForegroundColor Yellow
$fx10 = New-Fixture -Name "tamper-url"
$g10 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx10 -Mode "generate")
$m10 = Get-Content -LiteralPath $fx10.Out -Raw -Encoding UTF8 | ConvertFrom-Json
$m10.platforms."windows-x86_64".url = "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/download/v0.5.0/x.exe"
Write-Utf8 -Path $fx10.Out -Text ($m10 | ConvertTo-Json -Depth 8)
$v10 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx10 -Mode "verify")
Write-Case -Name "verify 拒绝（先决：生成成功）" -Ok ($g10.Code -eq 0 -and $v10.Code -eq 1 -and $v10.Text -match "E_URL_MISMATCH") -Detail $v10.Text

# ---------------- 11. 篡改清单：platforms 键 ----------------
Write-Host "`n[11] 清单 platforms 键错误" -ForegroundColor Yellow
$fx11 = New-Fixture -Name "tamper-platform"
$null = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx11 -Mode "generate")
$m11 = Get-Content -LiteralPath $fx11.Out -Raw -Encoding UTF8 | ConvertFrom-Json
$entry = $m11.platforms."windows-x86_64"
$m11.platforms = [pscustomobject]@{ "linux-x86_64" = $entry }
Write-Utf8 -Path $fx11.Out -Text ($m11 | ConvertTo-Json -Depth 8)
$v11 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx11 -Mode "verify")
Write-Case -Name "verify 拒绝" -Ok ($v11.Code -eq 1 -and $v11.Text -match "E_PLATFORM") -Detail $v11.Text

# ---------------- 12. 篡改清单：signature ----------------
Write-Host "`n[12] 清单 signature 与 .sig 不一致" -ForegroundColor Yellow
$fx12 = New-Fixture -Name "tamper-sig"
$null = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx12 -Mode "generate")
$m12 = Get-Content -LiteralPath $fx12.Out -Raw -Encoding UTF8 | ConvertFrom-Json
$m12.platforms."windows-x86_64".signature = "AAAA"
Write-Utf8 -Path $fx12.Out -Text ($m12 | ConvertTo-Json -Depth 8)
$v12 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx12 -Mode "verify")
Write-Case -Name "verify 拒绝" -Ok ($v12.Code -eq 1 -and $v12.Text -match "E_SIG_CONTENT") -Detail $v12.Text

# ---------------- 13. 篡改清单：缺 version ----------------
Write-Host "`n[13] 清单缺 version 字段" -ForegroundColor Yellow
$fx13 = New-Fixture -Name "tamper-field"
$null = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx13 -Mode "generate")
$m13 = Get-Content -LiteralPath $fx13.Out -Raw -Encoding UTF8 | ConvertFrom-Json
$m13.PSObject.Properties.Remove("version")
Write-Utf8 -Path $fx13.Out -Text ($m13 | ConvertTo-Json -Depth 8)
$v13 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx13 -Mode "verify")
Write-Case -Name "verify 拒绝" -Ok ($v13.Code -eq 1 -and $v13.Text -match "E_FIELD_MISSING") -Detail $v13.Text

# ---------------- 14. 篡改清单：pub_date ----------------
Write-Host "`n[14] 清单 pub_date 非法" -ForegroundColor Yellow
$fx14 = New-Fixture -Name "tamper-date"
$null = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx14 -Mode "generate")
$m14 = Get-Content -LiteralPath $fx14.Out -Raw -Encoding UTF8 | ConvertFrom-Json
$m14.pub_date = "2026-12-10 13:00"
Write-Utf8 -Path $fx14.Out -Text ($m14 | ConvertTo-Json -Depth 8)
$v14 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx14 -Mode "verify")
Write-Case -Name "verify 拒绝" -Ok ($v14.Code -eq 1 -and $v14.Text -match "E_PUBDATE") -Detail $v14.Text

# ---------------- 15. 清单不是 JSON ----------------
Write-Host "`n[15] 清单被写成非 JSON" -ForegroundColor Yellow
$fx15 = New-Fixture -Name "tamper-json"
$null = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx15 -Mode "generate")
Write-Utf8 -Path $fx15.Out -Text "{ not json"
$v15 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx15 -Mode "verify")
Write-Case -Name "verify 拒绝" -Ok ($v15.Code -eq 1 -and $v15.Text -match "E_JSON_PARSE") -Detail $v15.Text

# ---------------- 16. check 模式 ----------------
Write-Host "`n[16] check 模式只查版本一致性" -ForegroundColor Yellow
$fx16 = New-Fixture -Name "check-ok"
$c16 = Invoke-Manifest -ScriptArgs @("-Mode", "check", "-Root", $fx16.Dir)
Write-Case -Name "一致时通过且不生成文件" -Ok ($c16.Code -eq 0 -and -not (Test-Path -LiteralPath $fx16.Out)) -Detail $c16.Text
$c17 = Invoke-Manifest -ScriptArgs @("-Mode", "check", "-Root", $fx2.Dir)
Write-Case -Name "不一致时失败" -Ok ($c17.Code -eq 1 -and $c17.Text -match "E_VERSION_MISMATCH") -Detail $c17.Text

# ---------------- 17. 超长 Release Notes 截断 ----------------
Write-Host "`n[17] Release Notes 超长时截断为摘要" -ForegroundColor Yellow
$longNotes = "# v0.6.2 - fixture`n`n" + ("x" * 9000)
$fx18 = New-Fixture -Name "long-notes" -NotesText $longNotes
$g18 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx18 -Mode "generate")
if ($g18.Code -eq 0) {
  $m18 = Get-Content -LiteralPath $fx18.Out -Raw -Encoding UTF8 | ConvertFrom-Json
  $len = ([string]$m18.notes).Length
  Write-Case -Name "notes ≤ 4100 字符" -Ok ($len -le 4100) -Detail "实际 $len"
} else {
  Write-Case -Name "notes ≤ 4100 字符" -Ok $false -Detail $g18.Text
}

# ---------------- 18. R204：清单 notes 只取当前版本 ----------------
Write-Host "`n[18] latest.json notes 只含当前版本日志" -ForegroundColor Yellow
$mixedNotes = "# v0.6.2 - New`n`n- **Current feature:** belongs to 0.6.2.`n`n---`n`n# v0.6.1 - New`n`n- **History feature:** belongs to 0.6.1.`n"
$fx19 = New-Fixture -Name "notes-current-only" -NotesText $mixedNotes
$g19 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx19 -Mode "generate")
if ($g19.Code -eq 0) {
  $m19 = Get-Content -LiteralPath $fx19.Out -Raw -Encoding UTF8 | ConvertFrom-Json
  $n19 = [string]$m19.notes
  Write-Case -Name "保留当前版本内容" -Ok ($n19 -match "Current feature") $n19
  Write-Case -Name "剔除历史版本内容" -Ok (-not ($n19 -match "History feature") -and -not ($n19 -match "v0\.6\.1")) $n19
} else {
  Write-Case -Name "保留当前版本内容" -Ok $false -Detail $g19.Text
  Write-Case -Name "剔除历史版本内容" -Ok $false -Detail $g19.Text
}

# ---------------- 19. R204：找不到当前版本必须阻断 ----------------
Write-Host "`n[19] 更新日志缺少当前版本时阻断" -ForegroundColor Yellow
$fx20 = New-Fixture -Name "notes-missing-version" -NotesText "# v0.6.1 - New`n`n- old item.`n"
$g20 = Invoke-Manifest -ScriptArgs (New-Args -Fx $fx20 -Mode "generate")
Write-Case -Name "generate 失败且报 E_NOTES_SECTION" -Ok ($g20.Code -eq 1 -and $g20.Text -match "E_NOTES_SECTION") -Detail $g20.Text
Write-Case -Name "不生成清单文件" -Ok (-not (Test-Path -LiteralPath $fx20.Out)) $fx20.Out

# ---------------- 汇总 ----------------
Write-Host ""
Write-Host ("== 结果：passed=" + $script:passed + " failed=" + $script:failed + " ==") -ForegroundColor Cyan
Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
if ($script:failed -gt 0) { exit 1 }
exit 0
