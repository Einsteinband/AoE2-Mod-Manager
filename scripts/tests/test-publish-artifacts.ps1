#requires -Version 5.1
<#
  R231：scripts\publish-artifacts.ps1 的定向测试（不联网、不构建、不碰私钥、不写仓库）。

  验证真实函数行为，而不是源码里是否出现某个字符串：
    - 版本资源比较（"0.6.5" vs "0.6.5.0" 视为相等，0.6.4 vs 0.6.5 不等）；
    - 应用程序 EXE：缺失 / 0 字节 / 版本不符 / 正常；SHA256 可算；
    - NSIS 安装包：缺失 / 版本不符 / 签名缺失 / 签名 0 字节 / 正常；FileVersion 读自真实版本资源；
    - Portable ZIP：内部 EXE 版本与 SHA256；与构建 EXE 哈希不一致必须报错；ZIP 内无 EXE 必须报错；
    - latest.json：版本、正式 GitHub URL、非空签名；本地测试地址 / http / 版本不符必须报错。

  夹具用系统自带 EXE（自带版本资源），全部写在 %TEMP% 下，结束即删。

  用法：powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/test-publish-artifacts.ps1
  退出码：0 全部通过；1 有失败。
#>
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)   # scripts/tests -> 仓库根
$artifactsScript = Join-Path $root "scripts\publish-artifacts.ps1"
if (-not (Test-Path -LiteralPath $artifactsScript -PathType Leaf)) { throw "找不到被测脚本：$artifactsScript" }
. $artifactsScript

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

function Test-HasProblem {
  param($Result, [string]$Needle)
  foreach ($p in @($Result.Problems)) { if ($p -like ("*" + $Needle + "*")) { return $true } }
  return $false
}

# ---- 夹具：找一个带版本资源的系统 EXE ----
$fixtureExe = $null
foreach ($candidate in @(
    (Join-Path $env:SystemRoot "System32\cmd.exe"),
    (Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"),
    (Join-Path $env:SystemRoot "System32\notepad.exe")
  )) {
  if (-not (Test-Path -LiteralPath $candidate -PathType Leaf)) { continue }
  $vi = Get-ExeVersionInfo -Path $candidate
  if (-not [string]::IsNullOrWhiteSpace($vi.ProductVersion)) { $fixtureExe = $candidate; break }
}
if (-not $fixtureExe) { throw "找不到带版本资源的系统 EXE 作为测试夹具，无法运行本测试。" }
$fixtureVersion = Get-ComparableVersion -VersionInfo (Get-ExeVersionInfo -Path $fixtureExe) -Kind Product
Write-Host ("夹具 EXE：" + $fixtureExe + "（ProductVersion=" + $fixtureVersion + "）") -ForegroundColor DarkGray

$work = Join-Path $env:TEMP ("r231-artifacts-tests-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $work -Force | Out-Null

try {
  # =====================================================================
  Write-Host "`n[1] 版本资源比较" -ForegroundColor Cyan
  Write-Case "0.6.5 == 0.6.5" (Test-ArtifactVersion -Actual "0.6.5" -Expected "0.6.5")
  Write-Case "0.6.5.0 == 0.6.5（补零不误判）" (Test-ArtifactVersion -Actual "0.6.5.0" -Expected "0.6.5")
  Write-Case "0.6.4 != 0.6.5" (-not (Test-ArtifactVersion -Actual "0.6.4" -Expected "0.6.5"))
  Write-Case "空版本 != 0.6.5" (-not (Test-ArtifactVersion -Actual "" -Expected "0.6.5"))
  Write-Case "0.6 != 0.6.5" (-not (Test-ArtifactVersion -Actual "0.6" -Expected "0.6.5"))

  # =====================================================================
  Write-Host "`n[2] 应用程序 EXE 检查" -ForegroundColor Cyan
  $appDir = Join-Path $work "app"
  New-Item -ItemType Directory -Path $appDir -Force | Out-Null
  $appExe = Join-Path $appDir "aoe2-mod-manager.exe"
  Copy-Item -LiteralPath $fixtureExe -Destination $appExe

  $r = Test-ReleaseAppExe -ExePath $appExe -ExpectedVersion $fixtureVersion
  Write-Case "真实版本资源命中时通过" ($r.Ok -and -not [string]::IsNullOrWhiteSpace($r.Sha256)) ($r.Problems -join "; ")
  Write-Case "返回的大小与文件实际大小一致" ($r.SizeBytes -eq (Get-Item -LiteralPath $appExe).Length)

  $r = Test-ReleaseAppExe -ExePath $appExe -ExpectedVersion "0.6.5"
  if ($fixtureVersion -like "0.6.5*") {
    Write-Case "版本不符时阻断（跳过：夹具版本恰好是 0.6.5）" $true
  } else {
    Write-Case "版本不符时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "ProductVersion")) ($r.Problems -join "; ")
  }
  Write-Case "阻断信息指明读自 EXE 版本资源" (Test-HasProblem $r "版本资源") ($r.Problems -join "; ")

  $missing = Test-ReleaseAppExe -ExePath (Join-Path $work "nope\aoe2-mod-manager.exe") -ExpectedVersion "0.6.5"
  Write-Case "EXE 缺失时阻断" ((-not $missing.Ok) -and (Test-HasProblem $missing "不存在")) ($missing.Problems -join "; ")

  $emptyExe = Join-Path $appDir "empty.exe"
  New-Item -ItemType File -Path $emptyExe -Force | Out-Null
  $empty = Test-ReleaseAppExe -ExePath $emptyExe -ExpectedVersion "0.6.5"
  Write-Case "EXE 为 0 字节时阻断" ((-not $empty.Ok) -and (Test-HasProblem $empty "0 字节")) ($empty.Problems -join "; ")

  # =====================================================================
  Write-Host "`n[3] NSIS 安装包检查" -ForegroundColor Cyan
  $instDir = Join-Path $work "installer"
  New-Item -ItemType Directory -Path $instDir -Force | Out-Null
  $setup = Join-Path $instDir "AoE2 Mod Manager_0.6.5_x64-setup.exe"
  Copy-Item -LiteralPath $fixtureExe -Destination $setup
  $sig = "$setup.sig"
  Set-Content -LiteralPath $sig -Value "dW50cnVzdGVkIGNvbW1lbnQ6IHRlc3Q=" -Encoding ASCII

  $r = Test-ReleaseInstaller -InstallerPath $setup -SigPath $sig -ExpectedVersion $fixtureVersion
  Write-Case "安装包版本与签名齐全时通过" $r.Ok ($r.Problems -join "; ")
  Write-Case "读取安装包真实 FileVersion" (-not [string]::IsNullOrWhiteSpace($r.FileVersion))
  Write-Case "记录安装包 SHA256" (-not [string]::IsNullOrWhiteSpace($r.Sha256))
  Write-Case "记录签名文件字节数" ($r.SigBytes -gt 0)

  $r = Test-ReleaseInstaller -InstallerPath $setup -SigPath $sig -ExpectedVersion "0.6.5"
  if ($fixtureVersion -like "0.6.5*") {
    Write-Case "安装包版本不符时阻断（跳过：夹具版本恰好是 0.6.5）" $true
  } else {
    Write-Case "安装包版本不符时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "FileVersion")) ($r.Problems -join "; ")
  }

  $noSig = Test-ReleaseInstaller -InstallerPath $setup -SigPath (Join-Path $instDir "missing.sig") -ExpectedVersion $fixtureVersion
  Write-Case "签名文件缺失时阻断" ((-not $noSig.Ok) -and (Test-HasProblem $noSig "签名文件不存在")) ($noSig.Problems -join "; ")

  $emptySigPath = Join-Path $instDir "empty.sig"
  New-Item -ItemType File -Path $emptySigPath -Force | Out-Null
  $emptySig = Test-ReleaseInstaller -InstallerPath $setup -SigPath $emptySigPath -ExpectedVersion $fixtureVersion
  Write-Case "签名文件为 0 字节时阻断" ((-not $emptySig.Ok) -and (Test-HasProblem $emptySig "0 字节")) ($emptySig.Problems -join "; ")

  $noInstaller = Test-ReleaseInstaller -InstallerPath (Join-Path $instDir "nope.exe") -SigPath $sig -ExpectedVersion $fixtureVersion
  Write-Case "安装包缺失时阻断" ((-not $noInstaller.Ok) -and (Test-HasProblem $noInstaller "安装包不存在")) ($noInstaller.Problems -join "; ")

  # =====================================================================
  Write-Host "`n[4] Portable ZIP 检查" -ForegroundColor Cyan
  $stageRoot = Join-Path $work "portable-stage"
  $stage = Join-Path $stageRoot "AoE2 Mod Manager test"
  New-Item -ItemType Directory -Path $stage -Force | Out-Null
  Copy-Item -LiteralPath $fixtureExe -Destination (Join-Path $stage "aoe2-mod-manager.exe")
  Set-Content -LiteralPath (Join-Path $stage "README.txt") -Value "portable" -Encoding UTF8
  $zip = Join-Path $work "AoE2ModManager-0.6.5-win-x64-portable.zip"
  Compress-Archive -LiteralPath $stage -DestinationPath $zip -CompressionLevel Optimal

  $fixtureSha = (Get-FileHash -LiteralPath $fixtureExe -Algorithm SHA256).Hash.ToUpperInvariant()

  $r = Test-ReleasePortable -ZipPath $zip -ExpectedVersion $fixtureVersion -ExpectedExeSha256 $fixtureSha
  Write-Case "ZIP 内 EXE 哈希与构建 EXE 一致时通过" $r.Ok ($r.Problems -join "; ")
  Write-Case "读出 ZIP 内 EXE 的版本资源" ($r.InnerExeVersion -eq $fixtureVersion) ("actual=" + $r.InnerExeVersion)
  Write-Case "读出 ZIP 内 EXE 的 SHA256" ($r.InnerExeSha256 -eq $fixtureSha)

  $r = Test-ReleasePortable -ZipPath $zip -ExpectedVersion $fixtureVersion -ExpectedExeSha256 ("0" * 64)
  Write-Case "ZIP 内 EXE 与构建 EXE 不一致时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "不一致")) ($r.Problems -join "; ")

  $r = Test-ReleasePortable -ZipPath $zip -ExpectedVersion "0.6.5" -ExpectedExeSha256 $fixtureSha
  if ($fixtureVersion -like "0.6.5*") {
    Write-Case "ZIP 内 EXE 版本不符时阻断（跳过：夹具版本恰好是 0.6.5）" $true
  } else {
    Write-Case "ZIP 内 EXE 版本不符时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "ProductVersion")) ($r.Problems -join "; ")
  }

  $badStage = Join-Path $work "portable-no-exe"
  New-Item -ItemType Directory -Path $badStage -Force | Out-Null
  Set-Content -LiteralPath (Join-Path $badStage "README.txt") -Value "no exe" -Encoding UTF8
  $badZip = Join-Path $work "bad-portable.zip"
  Compress-Archive -LiteralPath $badStage -DestinationPath $badZip -CompressionLevel Optimal
  $r = Test-ReleasePortable -ZipPath $badZip -ExpectedVersion "0.6.5" -ExpectedExeSha256 $fixtureSha
  Write-Case "ZIP 内没有应用 EXE 时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "找不到")) ($r.Problems -join "; ")

  $r = Test-ReleasePortable -ZipPath (Join-Path $work "nope.zip") -ExpectedVersion "0.6.5"
  Write-Case "ZIP 缺失时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "不存在")) ($r.Problems -join "; ")

  # =====================================================================
  Write-Host "`n[5] latest.json 检查" -ForegroundColor Cyan
  $manifest = Join-Path $work "latest.json"
  $goodUrl = "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/download/v0.6.5/AoE2.Mod.Manager_0.6.5_x64-setup.exe"
  $good = [ordered]@{
    version   = "0.6.5"
    notes     = "x"
    pub_date  = "2026-12-12T00:00:00Z"
    platforms = @{ "windows-x86_64" = @{ signature = "dW50cnVzdGVkIGNvbW1lbnQ6IHRlc3Q="; url = $goodUrl } }
  }
  ($good | ConvertTo-Json -Depth 6) | Set-Content -LiteralPath $manifest -Encoding UTF8
  $r = Test-ReleaseManifest -ManifestPath $manifest -ExpectedVersion "0.6.5"
  Write-Case "正式 GitHub URL + 签名 + 版本正确时通过" $r.Ok ($r.Problems -join "; ")
  Write-Case "记录清单 URL 与签名长度" (($r.Url -eq $goodUrl) -and ($r.SignatureLength -gt 0))

  $r = Test-ReleaseManifest -ManifestPath $manifest -ExpectedVersion "0.6.4"
  Write-Case "清单版本不符时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "版本是")) ($r.Problems -join "; ")

  $good.platforms."windows-x86_64".url = "http://127.0.0.1:8787/AoE2.Mod.Manager_0.6.5_x64-setup.exe"
  ($good | ConvertTo-Json -Depth 6) | Set-Content -LiteralPath $manifest -Encoding UTF8
  $r = Test-ReleaseManifest -ManifestPath $manifest -ExpectedVersion "0.6.5"
  Write-Case "含本地测试地址时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "本地测试地址")) ($r.Problems -join "; ")
  Write-Case "非 https 时阻断" (Test-HasProblem $r "不是 https") ($r.Problems -join "; ")

  $good.platforms."windows-x86_64".url = "https://example.com/AoE2.Mod.Manager_0.6.5_x64-setup.exe"
  $good.platforms."windows-x86_64".signature = ""
  ($good | ConvertTo-Json -Depth 6) | Set-Content -LiteralPath $manifest -Encoding UTF8
  $r = Test-ReleaseManifest -ManifestPath $manifest -ExpectedVersion "0.6.5"
  Write-Case "URL 不在正式发布路径下时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "正式发布路径")) ($r.Problems -join "; ")
  Write-Case "signature 为空时阻断" (Test-HasProblem $r "signature 字段为空") ($r.Problems -join "; ")

  Set-Content -LiteralPath $manifest -Value "{ not json" -Encoding UTF8
  $r = Test-ReleaseManifest -ManifestPath $manifest -ExpectedVersion "0.6.5"
  Write-Case "清单无法解析时阻断" ((-not $r.Ok) -and (Test-HasProblem $r "无法解析")) ($r.Problems -join "; ")
}
finally {
  if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Host ""
Write-Host ("通过 " + $script:passed + " / 失败 " + $script:failed) -ForegroundColor $(if ($script:failed -eq 0) { "Green" } else { "Red" })
if ($script:failed -gt 0) { exit 1 }
exit 0
