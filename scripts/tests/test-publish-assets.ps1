#requires -Version 5.1
<#
  R200：scripts\publish-assets.ps1 的定向测试（不联网、不构建、不碰私钥、不写仓库）。

  重点验证真实函数行为，而不是源码里是否出现某个字符串：
    - 版本号 -> 远端 NSIS / .sig / Portable / latest.json 名称；
    - 本地带空格构建名 -> 远端点号名的映射；
    - latest.json 的 URL 与远端资产名逐字符一致（不含 %20）；
    - EXE / .sig 配对与缺失阻断；
    - 陌生或跨版本资产名不被当成合法资产；
    - 上传副本与源文件字节一致，源文件不被改动。

  用法：powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/test-publish-assets.ps1
  退出码：0 全部通过；1 有失败。
#>
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)   # scripts/tests -> 仓库根
$assetsScript = Join-Path $root "scripts\publish-assets.ps1"
if (-not (Test-Path -LiteralPath $assetsScript -PathType Leaf)) { throw "找不到被测脚本：$assetsScript" }
. $assetsScript

$script:passed = 0
$script:failed = 0

function Write-Case {
  param([string]$Name, [bool]$Ok, [string]$Detail = "")
  if ($Ok) {
    $script:passed++
    Write-Host ("  [PASS] " + $Name) -ForegroundColor Green
  } else {
    $script:failed++
    Write-Host ("  [FAIL] " + $Name + $(if ($Detail) { " -> " + $Detail } else { "" })) -ForegroundColor Red
  }
}

$work = Join-Path $env:TEMP ("r200-assets-tests-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $work -Force | Out-Null

function New-BinFile {
  param([string]$Path, [int]$Length, [byte]$Seed)
  $dir = Split-Path -Parent $Path
  if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
  $bytes = New-Object byte[] $Length
  for ($i = 0; $i -lt $Length; $i++) { $bytes[$i] = [byte](($Seed + $i) % 256) }
  [IO.File]::WriteAllBytes($Path, $bytes)
  return $Path
}

function Get-Sha {
  param([string]$Path)
  return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
}

Write-Host "== R200 远端资产命名定向测试 ==" -ForegroundColor Cyan
Write-Host "临时目录：$work" -ForegroundColor DarkGray

# ---------------- 1. 版本 -> 远端资产名 ----------------
Write-Host "`n[1] 版本 -> 远端资产名" -ForegroundColor Yellow
$v = "0.6.3"
Write-Case -Name "NSIS 名使用点号且带版本" `
  -Ok ((Get-RemoteNsisAssetName -Version $v) -eq "AoE2.Mod.Manager_0.6.3_x64-setup.exe") `
  -Detail (Get-RemoteNsisAssetName -Version $v)
Write-Case -Name ".sig 名 = 安装包名 + .sig" `
  -Ok ((Get-RemoteNsisSigAssetName -Version $v) -eq "AoE2.Mod.Manager_0.6.3_x64-setup.exe.sig") `
  -Detail (Get-RemoteNsisSigAssetName -Version $v)
Write-Case -Name "latest.json 名不变" -Ok ((Get-RemoteManifestAssetName) -eq "latest.json")
Write-Case -Name "Portable 名保持既有规则" `
  -Ok ((Get-RemotePortableAssetName -Version $v) -eq "AoE2ModManager-0.6.3-win-x64-portable.zip") `
  -Detail (Get-RemotePortableAssetName -Version $v)
$all = @(Get-RemoteAssetNames -Version $v)
Write-Case -Name "资产集合为 exe/sig/manifest/portable 四项且顺序固定" `
  -Ok ($all.Count -eq 4 -and $all[0] -like "*.exe" -and $all[1] -like "*.exe.sig" -and $all[2] -eq "latest.json" -and $all[3] -like "*.zip") `
  -Detail ($all -join " | ")

# ---------------- 2. 本地带空格名 -> 远端点号名 ----------------
Write-Host "`n[2] 本地构建名 -> 远端资产名映射" -ForegroundColor Yellow
$localExe = "AoE2 Mod Manager_0.6.3_x64-setup.exe"
$localSig = "AoE2 Mod Manager_0.6.3_x64-setup.exe.sig"
Write-Case -Name "本地 EXE 名映射到远端 EXE 名" `
  -Ok ((ConvertTo-RemoteAssetName -LocalName $localExe) -eq (Get-RemoteNsisAssetName -Version $v)) `
  -Detail (ConvertTo-RemoteAssetName -LocalName $localExe)
Write-Case -Name "本地 .sig 名映射到远端 .sig 名" `
  -Ok ((ConvertTo-RemoteAssetName -LocalName $localSig) -eq (Get-RemoteNsisSigAssetName -Version $v))
Write-Case -Name "已映射的名字符合本版本资产类型" `
  -Ok ((Get-RemoteAssetKind -Name (ConvertTo-RemoteAssetName -LocalName $localSig) -Version $v) -eq 'nsis-sig')
Write-Case -Name "无空格名字不被改动" `
  -Ok ((ConvertTo-RemoteAssetName -LocalName "AoE2ModManager-0.6.3-win-x64-portable.zip") -eq "AoE2ModManager-0.6.3-win-x64-portable.zip")
Write-Case -Name "空名字被拒绝" `
  -Ok ($(try { $null = ConvertTo-RemoteAssetName -LocalName "  "; $false } catch { $true }))

# ---------------- 3. latest.json URL 与远端资产名一致 ----------------
Write-Host "`n[3] latest.json URL" -ForegroundColor Yellow
$url = Build-RemoteAssetUrl -Repo "Einsteinband/AoE2-Mod-Manager" -Tag "v0.6.3" -AssetName (Get-RemoteNsisAssetName -Version $v)
$expectUrl = "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/download/v0.6.3/AoE2.Mod.Manager_0.6.3_x64-setup.exe"
Write-Case -Name "URL 指向远端点号资产" -Ok ($url -eq $expectUrl) -Detail $url
Write-Case -Name "URL 不含 %20（空格已不存在）" -Ok (-not ($url -match '%20'))
Write-Case -Name "URL 末尾文件名与 Get-RemoteNsisAssetName 完全一致" `
  -Ok ((Split-Path -Leaf $url) -eq (Get-RemoteNsisAssetName -Version $v))
Write-Case -Name "非法仓库标识被拒绝" `
  -Ok ($(try { $null = Build-RemoteAssetUrl -Repo "no-slash" -Tag "v0.6.3" -AssetName "a.exe"; $false } catch { $true }))

# ---------------- 4. 资产类型判定 ----------------
Write-Host "`n[4] 资产类型判定（未知资产不得被误认）" -ForegroundColor Yellow
Write-Case -Name "本版本 EXE 判为 nsis" -Ok ((Get-RemoteAssetKind -Name (Get-RemoteNsisAssetName -Version $v) -Version $v) -eq 'nsis')
Write-Case -Name "本版本 .sig 判为 nsis-sig" -Ok ((Get-RemoteAssetKind -Name (Get-RemoteNsisSigAssetName -Version $v) -Version $v) -eq 'nsis-sig')
Write-Case -Name "latest.json 判为 manifest" -Ok ((Get-RemoteAssetKind -Name "latest.json" -Version $v) -eq 'manifest')
Write-Case -Name "本版本 Portable 判为 portable" -Ok ((Get-RemoteAssetKind -Name (Get-RemotePortableAssetName -Version $v) -Version $v) -eq 'portable')
foreach ($bad in @(
    "AoE2 Mod Manager_0.6.3_x64-setup.exe",          # 带空格：本地名不是合法远端资产
    "AoE2.Mod.Manager_0.6.2_x64-setup.exe",          # 跨版本
    "AoE2.Mod.Manager_0.6.3_x64-setup.exe.sig.bak",  # 后缀变体
    "AoE2.Mod.Manager_0.6.3_x64-setup.msi",          # 别的安装器
    "unknown.bin"
  )) {
  Write-Case -Name ("陌生/跨版本资产判为 unknown：" + $bad) `
    -Ok ((Get-RemoteAssetKind -Name $bad -Version $v) -eq 'unknown')
}

# ---------------- 5. 副本与配对 ----------------
Write-Host "`n[5] 上传副本与 EXE/.sig 配对" -ForegroundColor Yellow
$srcDir = Join-Path $work "bundle\nsis"
$srcExe = New-BinFile -Path (Join-Path $srcDir $localExe) -Length 2048 -Seed 11
$srcSig = Join-Path $srcDir $localSig
[IO.File]::WriteAllText($srcSig, "untrusted comment: signature`nAAAA`n", (New-Object System.Text.UTF8Encoding($false)))

$dstDir = Join-Path $srcDir "release-assets"
$dstExe = Join-Path $dstDir (Get-RemoteNsisAssetName -Version $v)
$dstSig = Join-Path $dstDir (Get-RemoteNsisSigAssetName -Version $v)

$exeShaBefore = Get-Sha $srcExe
$sigTextBefore = [IO.File]::ReadAllText($srcSig)

$null = New-ReleaseAssetCopy -SourcePath $srcExe -DestinationPath $dstExe
$null = New-ReleaseAssetCopy -SourcePath $srcSig -DestinationPath $dstSig

Write-Case -Name "副本 EXE 与源文件哈希一致" -Ok ((Get-Sha $dstExe) -eq $exeShaBefore)
Write-Case -Name "副本 .sig 文本与源文件逐字符一致" -Ok (([IO.File]::ReadAllText($dstSig)) -eq $sigTextBefore)
Write-Case -Name "源文件未被修改（哈希不变）" -Ok ((Get-Sha $srcExe) -eq $exeShaBefore)
Write-Case -Name "源文件仍在原路径（未被移动/改名）" -Ok (Test-Path -LiteralPath $srcExe)

$pairOk = Test-ReleaseAssetPair -ExePath $dstExe -SigPath $dstSig -Version $v
Write-Case -Name "完整配对通过" -Ok ($pairOk.Ok) -Detail ($pairOk.Problems -join "; ")
Write-Case -Name "配对结果回报远端资产名" `
  -Ok ($pairOk.ExeName -eq (Get-RemoteNsisAssetName -Version $v) -and $pairOk.SigName -eq (Get-RemoteNsisSigAssetName -Version $v))

$pairNoExe = Test-ReleaseAssetPair -ExePath (Join-Path $dstDir "missing.exe") -SigPath $dstSig -Version $v
Write-Case -Name "缺少 EXE 时阻断" -Ok ((-not $pairNoExe.Ok) -and (($pairNoExe.Problems -join ";") -match '缺少 NSIS 安装包'))

$pairNoSig = Test-ReleaseAssetPair -ExePath $dstExe -SigPath (Join-Path $dstDir "missing.exe.sig") -Version $v
Write-Case -Name "缺少 .sig 时阻断" -Ok ((-not $pairNoSig.Ok) -and (($pairNoSig.Problems -join ";") -match '缺少签名文件'))

$wrongVersionSig = Join-Path $dstDir (Get-RemoteNsisSigAssetName -Version "0.6.2")
[IO.File]::WriteAllText($wrongVersionSig, "untrusted comment: signature`nBBBB`n", (New-Object System.Text.UTF8Encoding($false)))
$pairCross = Test-ReleaseAssetPair -ExePath $dstExe -SigPath $wrongVersionSig -Version $v
Write-Case -Name "跨版本 .sig 时阻断" -Ok ((-not $pairCross.Ok) -and (($pairCross.Problems -join ";") -match '签名不是本版本的远端资产名'))

$spaceSig = Join-Path $srcDir $localSig
$pairSpace = Test-ReleaseAssetPair -ExePath $dstExe -SigPath $spaceSig -Version $v
Write-Case -Name "带空格本地 .sig 不被当作远端资产" -Ok (-not $pairSpace.Ok) -Detail ($pairSpace.Problems -join "; ")

# ---------------- 6. 历史版本命名兼容 ----------------
Write-Host "`n[6] 历史版本命名兼容（v0.6.1 / v0.6.2 远端实际资产名）" -ForegroundColor Yellow
foreach ($pair in @(
    @{ Ver = "0.6.1"; Exe = "AoE2.Mod.Manager_0.6.1_x64-setup.exe"; Zip = "AoE2ModManager-0.6.1-win-x64-portable.zip" },
    @{ Ver = "0.6.2"; Exe = "AoE2.Mod.Manager_0.6.2_x64-setup.exe"; Zip = "AoE2ModManager-0.6.2-win-x64-portable.zip" },
    @{ Ver = "0.6.3"; Exe = "AoE2.Mod.Manager_0.6.3_x64-setup.exe"; Zip = "AoE2ModManager-0.6.3-win-x64-portable.zip" }
  )) {
  Write-Case -Name ("v" + $pair.Ver + " EXE 名与历史 Release 一致") `
    -Ok ((Get-RemoteNsisAssetName -Version $pair.Ver) -eq $pair.Exe) `
    -Detail (Get-RemoteNsisAssetName -Version $pair.Ver)
  Write-Case -Name ("v" + $pair.Ver + " Portable 名保持不变") `
    -Ok ((Get-RemotePortableAssetName -Version $pair.Ver) -eq $pair.Zip) `
    -Detail (Get-RemotePortableAssetName -Version $pair.Ver)
}

# ---------------- 汇总 ----------------
Write-Host ""
Write-Host ("== 结果：passed=" + $script:passed + " failed=" + $script:failed + " ==") -ForegroundColor Cyan
Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
if ($script:failed -gt 0) { exit 1 }
exit 0
