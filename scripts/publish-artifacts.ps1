# scripts/publish-artifacts.ps1
# R231：正式构建产物一致性检查（唯一实现，publish.ps1 与测试共同 dot-source）。
#
# 背景（R228 事故）：
#   v0.6.5 测试源里放的是 R220 之前的旧构建，但文件名、ProductVersion、minisign 签名
#   全部正确 —— 现有发布流程只能证明「签名与版本号对」，不能证明「包内代码是本轮源码」。
#   本文件补的就是这一层：读真实版本资源 + 算真实哈希，用产物自身的证据说话。
#
# 边界（不要扩大）：
#   - 只读：读版本资源、算 SHA256、必要时把 ZIP 解到临时目录再删掉；
#   - 不修改产物、不重新签名、不安装、不联网、不读写用户环境变量；
#   - 不负责 NSIS 内部 EXE 的提取（本机没有可靠的 7z 等工具，见 Test-ReleasePortable 注释）。
#
# 兼容性：PowerShell 5.1（发布脚本由 powershell.exe 调用）。

function Get-ArtifactSha256 {
  <#
    .SYNOPSIS
      文件 SHA256（大写十六进制）。读不到时返回 $null，不抛异常。
  #>
  param([Parameter(Mandatory = $true)][string]$Path)
  try {
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToUpperInvariant()
  } catch {
    return $null
  }
}

function Get-VersionTriplet {
  <#
    .SYNOPSIS
      把版本文本规范化成 Major.Minor.Build 三段，便于跨表示形式比较
      （"0.6.5" / "0.6.5.0" / "0.6.5-beta" 都能落到同一三段）。
      无法解析时返回 $null。
  #>
  param([string]$Text)
  if ([string]::IsNullOrWhiteSpace($Text)) { return $null }
  $clean = ($Text.Trim() -split '[-+]')[0]
  $parts = @($clean -split '\.')
  if ($parts.Count -lt 2) { return $null }
  $nums = New-Object System.Collections.Generic.List[string]
  foreach ($p in $parts) {
    if ($p -notmatch '^\d+$') { break }
    $nums.Add([string][int]$p)
    if ($nums.Count -ge 3) { break }
  }
  if ($nums.Count -lt 2) { return $null }
  while ($nums.Count -lt 3) { $nums.Add("0") }
  return ($nums -join ".")
}

function Test-ArtifactVersion {
  <#
    .SYNOPSIS
      版本资源是否等于预期版本（按三段规范化比较，避免 "0.6.5" vs "0.6.5.0" 误判）。
  #>
  param([string]$Actual, [string]$Expected)
  $a = Get-VersionTriplet -Text $Actual
  $e = Get-VersionTriplet -Text $Expected
  if ($null -eq $a -or $null -eq $e) { return $false }
  return ($a -eq $e)
}

function Get-ExeVersionInfo {
  <#
    .SYNOPSIS
      读 EXE 真实版本资源（不是文件名、不是源码里的版本字符串）。

    .NOTES
      同时返回 *Raw（数值形式）。原因：Windows 文件的 ProductVersion/FileVersion 显示串
      会随语言块选择变化（实测 cmd.exe：源路径读到 10.0.19041.4522，同字节副本读到
      10.0.19041.4355，而 Raw 两处都是 10.0.19041.4355）。判断版本一致性时优先用 Raw，
      显示串只用于报告。
  #>
  param([Parameter(Mandatory = $true)][string]$Path)
  $info = $null
  try { $info = (Get-Item -LiteralPath $Path -ErrorAction Stop).VersionInfo } catch { $info = $null }
  return [pscustomobject]@{
    ProductVersion    = if ($info) { [string]$info.ProductVersion } else { "" }
    FileVersion       = if ($info) { [string]$info.FileVersion } else { "" }
    ProductVersionRaw = if ($info) { [string]$info.ProductVersionRaw } else { "" }
    FileVersionRaw    = if ($info) { [string]$info.FileVersionRaw } else { "" }
    ProductName       = if ($info) { [string]$info.ProductName } else { "" }
  }
}

function Get-ComparableVersion {
  <#
    .SYNOPSIS
      取一个适合做版本一致性比较的文本：优先数值 Raw，其次显示串。
  #>
  param($VersionInfo, [ValidateSet("Product", "File")][string]$Kind = "Product")
  if ($null -eq $VersionInfo) { return "" }
  $raw = if ($Kind -eq "Product") { [string]$VersionInfo.ProductVersionRaw } else { [string]$VersionInfo.FileVersionRaw }
  if (-not [string]::IsNullOrWhiteSpace($raw)) { return $raw }
  $text = if ($Kind -eq "Product") { [string]$VersionInfo.ProductVersion } else { [string]$VersionInfo.FileVersion }
  return [string]$text
}

function Test-ReleaseAppExe {
  <#
    .SYNOPSIS
      正式构建的应用程序 EXE 检查：存在 / 非空 / ProductVersion 与版本号一致 / 可算 SHA256。
    .OUTPUTS
      Ok, Problems[], Path, SizeBytes, ProductVersion, FileVersion, Sha256
  #>
  param(
    [Parameter(Mandatory = $true)][string]$ExePath,
    [Parameter(Mandatory = $true)][string]$ExpectedVersion
  )
  $problems = @()
  $sizeBytes = 0
  $sha = ""
  $ver = [pscustomobject]@{ ProductVersion = ""; FileVersion = ""; ProductName = "" }

  if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    $problems += "应用程序 EXE 不存在：$ExePath（构建失败或产物被清理）"
  } else {
    $sizeBytes = (Get-Item -LiteralPath $ExePath).Length
    if ($sizeBytes -le 0) { $problems += "应用程序 EXE 大小为 0 字节：$ExePath" }
    $ver = Get-ExeVersionInfo -Path $ExePath
    if (-not (Test-ArtifactVersion -Actual (Get-ComparableVersion -VersionInfo $ver -Kind Product) -Expected $ExpectedVersion)) {
      $problems += ("应用程序 EXE 的 ProductVersion 是 '" + $ver.ProductVersion + "' / Raw '" + $ver.ProductVersionRaw + "'，预期 '" + $ExpectedVersion + "'（读自 EXE 版本资源，不是文件名）")
    }
    $sha = [string](Get-ArtifactSha256 -Path $ExePath)
    if ([string]::IsNullOrWhiteSpace($sha)) { $problems += "无法计算应用程序 EXE 的 SHA256：$ExePath" }
  }

  return [pscustomobject]@{
    Ok             = ($problems.Count -eq 0)
    Problems       = $problems
    Path           = $ExePath
    SizeBytes      = $sizeBytes
    ProductVersion = $ver.ProductVersion
    FileVersion    = $ver.FileVersion
    Sha256         = $sha
  }
}

function Test-ReleaseInstaller {
  <#
    .SYNOPSIS
      NSIS 安装包检查：存在 / 非空 / 版本资源与版本号一致 / .sig 存在且非空 / 可算 SHA256。
      只读检查，不验签（验签是应用内 verifier 与 update-manifest.ps1 的职责）。
    .OUTPUTS
      Ok, Problems[], Path, SizeBytes, ProductVersion, FileVersion, Sha256, SigBytes
  #>
  param(
    [Parameter(Mandatory = $true)][string]$InstallerPath,
    [Parameter(Mandatory = $true)][string]$SigPath,
    [Parameter(Mandatory = $true)][string]$ExpectedVersion
  )
  $problems = @()
  $sizeBytes = 0
  $sigBytes = 0
  $sha = ""
  $ver = [pscustomobject]@{ ProductVersion = ""; FileVersion = ""; ProductName = "" }

  if (-not (Test-Path -LiteralPath $InstallerPath -PathType Leaf)) {
    $problems += "NSIS 安装包不存在：$InstallerPath"
  } else {
    $sizeBytes = (Get-Item -LiteralPath $InstallerPath).Length
    if ($sizeBytes -le 0) { $problems += "NSIS 安装包大小为 0 字节：$InstallerPath" }
    $ver = Get-ExeVersionInfo -Path $InstallerPath
    if (-not (Test-ArtifactVersion -Actual (Get-ComparableVersion -VersionInfo $ver -Kind File) -Expected $ExpectedVersion)) {
      $problems += ("NSIS 安装包的 FileVersion 是 '" + $ver.FileVersion + "' / Raw '" + $ver.FileVersionRaw + "'，预期 '" + $ExpectedVersion + "'")
    }
    $sha = [string](Get-ArtifactSha256 -Path $InstallerPath)
    if ([string]::IsNullOrWhiteSpace($sha)) { $problems += "无法计算 NSIS 安装包的 SHA256：$InstallerPath" }
  }

  if (-not (Test-Path -LiteralPath $SigPath -PathType Leaf)) {
    $problems += "签名文件不存在：$SigPath（TAURI_SIGNING_PRIVATE_KEY 可能未生效）"
  } else {
    $sigBytes = (Get-Item -LiteralPath $SigPath).Length
    if ($sigBytes -le 0) { $problems += "签名文件大小为 0 字节：$SigPath" }
  }

  return [pscustomobject]@{
    Ok             = ($problems.Count -eq 0)
    Problems       = $problems
    Path           = $InstallerPath
    SizeBytes      = $sizeBytes
    ProductVersion = $ver.ProductVersion
    FileVersion    = $ver.FileVersion
    Sha256         = $sha
    SigBytes       = $sigBytes
  }
}

function Test-ReleasePortable {
  <#
    .SYNOPSIS
      Portable ZIP 检查：存在且非空；解压后读内部 EXE 的真实版本资源与 SHA256，
      并与本次构建的应用程序 EXE SHA256 比对（必须完全一致，证明是同一份二进制）。

    .NOTES
      为什么不直接解 NSIS：本机没有 7z 等可可靠解出 NSIS/LZMA 段的工具，用文件时间或
      版本字符串代替哈希属于「看起来通过」的假验证，因此不做。
      等价性链条：NSIS 与 Portable 都由同一次构建的
      `src-tauri\target\release\aoe2-mod-manager.exe` 生成（Portable 走 `-NoBuild` 复用），
      这里把「Portable 内 EXE == 该构建 EXE」证死，即覆盖「两个产物来自同一份 EXE」。

    .OUTPUTS
      Ok, Problems[], Path, ZipBytes, InnerExeName, InnerExeVersion, InnerExeSha256
  #>
  param(
    [Parameter(Mandatory = $true)][string]$ZipPath,
    [Parameter(Mandatory = $true)][string]$ExpectedVersion,
    [string]$ExpectedExeSha256 = "",
    [string]$InnerExeName = "aoe2-mod-manager.exe"
  )
  $problems = @()
  $zipBytes = 0
  $innerSha = ""
  $innerVer = ""
  $innerName = ""

  if (-not (Test-Path -LiteralPath $ZipPath -PathType Leaf)) {
    $problems += "Portable ZIP 不存在：$ZipPath"
    return [pscustomobject]@{
      Ok = $false; Problems = $problems; Path = $ZipPath; ZipBytes = 0
      InnerExeName = ""; InnerExeVersion = ""; InnerExeSha256 = ""
    }
  }

  $zipBytes = (Get-Item -LiteralPath $ZipPath).Length
  if ($zipBytes -le 0) { $problems += "Portable ZIP 大小为 0 字节：$ZipPath" }

  $work = Join-Path ([IO.Path]::GetTempPath()) ("aoe2mm-artifact-check-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
  try {
    New-Item -ItemType Directory -Path $work -Force | Out-Null
    try {
      Expand-Archive -LiteralPath $ZipPath -DestinationPath $work -Force -ErrorAction Stop
    } catch {
      $problems += ("Portable ZIP 解压失败：" + $_.Exception.Message)
      return [pscustomobject]@{
        Ok = $false; Problems = $problems; Path = $ZipPath; ZipBytes = $zipBytes
        InnerExeName = ""; InnerExeVersion = ""; InnerExeSha256 = ""
      }
    }

    $candidates = @(Get-ChildItem -LiteralPath $work -Recurse -File -Filter $InnerExeName -ErrorAction SilentlyContinue)
    if ($candidates.Count -eq 0) {
      $problems += "Portable ZIP 内找不到 $InnerExeName"
    } elseif ($candidates.Count -gt 1) {
      $problems += ("Portable ZIP 内有 " + $candidates.Count + " 个 $InnerExeName，无法确定正式产物")
    } else {
      $inner = $candidates[0]
      $innerName = $inner.Name
      $vi = Get-ExeVersionInfo -Path $inner.FullName
      $innerVer = if (-not [string]::IsNullOrWhiteSpace($vi.ProductVersionRaw)) { $vi.ProductVersionRaw } else { $vi.ProductVersion }
      if (-not (Test-ArtifactVersion -Actual $innerVer -Expected $ExpectedVersion)) {
        $problems += ("Portable ZIP 内 EXE 的 ProductVersion 是 '" + $innerVer + "'，预期 '" + $ExpectedVersion + "'")
      }
      $innerSha = [string](Get-ArtifactSha256 -Path $inner.FullName)
      if ([string]::IsNullOrWhiteSpace($innerSha)) {
        $problems += "无法计算 Portable ZIP 内 EXE 的 SHA256"
      } elseif (-not [string]::IsNullOrWhiteSpace($ExpectedExeSha256) -and $innerSha -ne $ExpectedExeSha256.ToUpperInvariant()) {
        $problems += ("Portable ZIP 内 EXE 的 SHA256(" + $innerSha + ") 与本次构建的应用程序 EXE(" + $ExpectedExeSha256.ToUpperInvariant() + ") 不一致 —— 两者不是同一份二进制")
      }
    }
  } finally {
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
  }

  return [pscustomobject]@{
    Ok             = ($problems.Count -eq 0)
    Problems       = $problems
    Path           = $ZipPath
    ZipBytes       = $zipBytes
    InnerExeName   = $innerName
    InnerExeVersion = $innerVer
    InnerExeSha256 = $innerSha
  }
}

function Test-ReleaseManifest {
  <#
    .SYNOPSIS
      latest.json 检查：版本正确 / URL 指向正式 GitHub Release 资产 / 签名字段非空 / 不含本地测试地址。
      只做静态字段检查，不做密码学验签。
    .OUTPUTS
      Ok, Problems[], Path, Version, Url, SignatureLength
  #>
  param(
    [Parameter(Mandatory = $true)][string]$ManifestPath,
    [Parameter(Mandatory = $true)][string]$ExpectedVersion,
    [string]$ExpectedUrlPrefix = "https://github.com/Einsteinband/AoE2-Mod-Manager/releases/download/"
  )
  $problems = @()
  $ver = ""
  $url = ""
  $sigLen = 0

  if (-not (Test-Path -LiteralPath $ManifestPath -PathType Leaf)) {
    $problems += "latest.json 不存在：$ManifestPath"
    return [pscustomobject]@{ Ok = $false; Problems = $problems; Path = $ManifestPath; Version = ""; Url = ""; SignatureLength = 0 }
  }

  $json = $null
  try { $json = Get-Content -LiteralPath $ManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json } catch {
    $problems += ("latest.json 无法解析：" + $_.Exception.Message)
  }

  if ($null -ne $json) {
    $ver = [string]$json.version
    if ($ver -ne $ExpectedVersion) { $problems += ("latest.json 版本是 '" + $ver + "'，预期 '" + $ExpectedVersion + "'") }

    $platform = $null
    if ($json.platforms) { $platform = $json.platforms.'windows-x86_64' }
    if ($null -eq $platform) {
      $problems += "latest.json 缺少 platforms.windows-x86_64 段"
    } else {
      $url = [string]$platform.url
      if ([string]::IsNullOrWhiteSpace($url)) {
        $problems += "latest.json 缺少下载 URL"
      } else {
        if (-not $url.StartsWith($ExpectedUrlPrefix, [StringComparison]::OrdinalIgnoreCase)) {
          $problems += ("latest.json 下载 URL 不在正式发布路径下：" + $url)
        }
        if ($url -match '127\.0\.0\.1|localhost|:\d{2,5}/') {
          $problems += ("latest.json 下载 URL 含本地测试地址特征：" + $url)
        }
        if ($url -match '^http://') {
          $problems += ("latest.json 下载 URL 不是 https：" + $url)
        }
      }
      $sigValue = [string]$platform.signature
      $sigLen = $sigValue.Trim().Length
      if ($sigLen -le 0) { $problems += "latest.json 的 signature 字段为空" }
    }
  }

  return [pscustomobject]@{
    Ok              = ($problems.Count -eq 0)
    Problems        = $problems
    Path            = $ManifestPath
    Version         = $ver
    Url             = $url
    SignatureLength = $sigLen
  }
}
