# scripts/publish-assets.ps1
# R200：GitHub Release 远端资产命名的唯一来源。
#
# 背景（R199 审查 P0-1）：
#   tauri 本地构建产物是 "AoE2 Mod Manager_<ver>_x64-setup.exe"（productName 带空格），
#   而 GitHub 上传后资产名里的空格会变成点号 —— 历史 Release 的实际资产名是：
#     v0.6.1 / v0.6.2 -> AoE2.Mod.Manager_<ver>_x64-setup.exe
#   若资产校验与 latest.json 的 URL 仍按带空格的名字拼，必然出现
#   「上传成功但校验报告缺失」以及「清单 URL 404」。
#
# 约定：
#   - 远端资产名是唯一标准；本地构建产物只是中间产物，保留原名不做改动；
#   - 上传前按远端名字生成一份副本（不修改二进制、不重新签名、不改签名格式）；
#   - 本文件被 publish.ps1、scripts/update-manifest.ps1、测试共同 dot-source，
#     禁止各脚本再自行拼接资产名。
#
# 兼容性：PowerShell 5.1（发布脚本由 powershell.exe 调用）。

function Get-RemoteNsisAssetName {
  <#
    .SYNOPSIS
      NSIS 安装包在 GitHub Release 上的资产名。
  #>
  param([Parameter(Mandatory = $true)][string]$Version)
  return ("AoE2.Mod.Manager_" + $Version + "_x64-setup.exe")
}

function Get-RemoteNsisSigAssetName {
  <#
    .SYNOPSIS
      NSIS 签名文件在 GitHub Release 上的资产名（永远是安装包名 + ".sig"）。
  #>
  param([Parameter(Mandatory = $true)][string]$Version)
  return ((Get-RemoteNsisAssetName -Version $Version) + ".sig")
}

function Get-RemotePortableAssetName {
  <#
    .SYNOPSIS
      Portable ZIP 的远端资产名（沿用既有规则，不含空格）。
  #>
  param([Parameter(Mandatory = $true)][string]$Version)
  return ("AoE2ModManager-" + $Version + "-win-x64-portable.zip")
}

function Get-RemoteManifestAssetName {
  <#
    .SYNOPSIS
      更新清单的远端资产名。
  #>
  return "latest.json"
}

function Get-RemoteAssetNames {
  <#
    .SYNOPSIS
      一次发布应当上传的全部远端资产名（顺序固定：exe / sig / manifest / portable）。
  #>
  param([Parameter(Mandatory = $true)][string]$Version)
  return @(
    (Get-RemoteNsisAssetName -Version $Version),
    (Get-RemoteNsisSigAssetName -Version $Version),
    (Get-RemoteManifestAssetName),
    (Get-RemotePortableAssetName -Version $Version)
  )
}

function ConvertTo-RemoteAssetName {
  <#
    .SYNOPSIS
      把本地构建产物的文件名映射成 GitHub 上的实际资产名。
    .DESCRIPTION
      只做一条已被历史 Release 证实的转换：空格 -> 点号。
      不做小写化、不剥离版本号、不猜测其它规则；转换后的名字是否符合本版本资产，
      由 Get-RemoteAssetKind 判定。
  #>
  param([Parameter(Mandatory = $true)][string]$LocalName)
  if ([string]::IsNullOrWhiteSpace($LocalName)) {
    throw "本地文件名不能为空。"
  }
  return $LocalName.Replace(' ', '.')
}

function Get-RemoteAssetKind {
  <#
    .SYNOPSIS
      判断一个远端资产名属于哪一类：nsis / nsis-sig / manifest / portable / unknown。
    .DESCRIPTION
      精确匹配，不做前缀或后缀通配：只有与本版本规定名字完全一致才算合法资产，
      其它文件（包括别的版本、别的架构、陌生文件名）一律 unknown。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Name,
    [Parameter(Mandatory = $true)][string]$Version
  )
  if ($Name -eq (Get-RemoteNsisAssetName -Version $Version)) { return 'nsis' }
  if ($Name -eq (Get-RemoteNsisSigAssetName -Version $Version)) { return 'nsis-sig' }
  if ($Name -eq (Get-RemoteManifestAssetName)) { return 'manifest' }
  if ($Name -eq (Get-RemotePortableAssetName -Version $Version)) { return 'portable' }
  return 'unknown'
}

function Build-RemoteAssetUrl {
  <#
    .SYNOPSIS
      生成某个远端资产的下载地址（latest.json 里用的就是它）。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Repo,
    [Parameter(Mandatory = $true)][string]$Tag,
    [Parameter(Mandatory = $true)][string]$AssetName
  )
  if ($Repo -notmatch '^[^/]+/[^/]+$') {
    throw "仓库标识必须是 owner/repo：$Repo"
  }
  if ([string]::IsNullOrWhiteSpace($Tag)) {
    throw "Tag 不能为空。"
  }
  return ("https://github.com/" + $Repo + "/releases/download/" + $Tag + "/" + [Uri]::EscapeDataString($AssetName))
}

function New-ReleaseAssetCopy {
  <#
    .SYNOPSIS
      按远端名字复制一份上传用副本（内容逐字节相同）。
    .DESCRIPTION
      只做文件复制并校验长度一致：不修改二进制、不重新签名、不改签名文本格式。
      目标目录不存在时创建（发布流程里位于已忽略的 target/ 之下）。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$SourcePath,
    [Parameter(Mandatory = $true)][string]$DestinationPath
  )
  if (-not (Test-Path -LiteralPath $SourcePath -PathType Leaf)) {
    throw "缺少待复制的源文件：$SourcePath"
  }
  $dir = Split-Path -Parent $DestinationPath
  if ($dir -and -not (Test-Path -LiteralPath $dir)) {
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
  }
  [IO.File]::Copy($SourcePath, $DestinationPath, $true)
  $srcLen = (Get-Item -LiteralPath $SourcePath).Length
  $dstLen = (Get-Item -LiteralPath $DestinationPath).Length
  if ($srcLen -ne $dstLen) {
    throw ("复制后大小不一致：$SourcePath ($srcLen) -> $DestinationPath ($dstLen)")
  }
  return (Get-Item -LiteralPath $DestinationPath)
}

function Test-ReleaseAssetPair {
  <#
    .SYNOPSIS
      校验 NSIS 安装包与 .sig 是否成对、且都使用本版本的远端资产名。
    .DESCRIPTION
      任一条不满足即返回 Ok=$false 并给出 Problems：
        - 安装包或签名缺失；
        - 文件名不是本版本的远端资产名（别的版本 / 陌生文件名）；
        - 签名名不等于「安装包名 + .sig」。
  #>
  param(
    [string]$ExePath = "",
    [string]$SigPath = "",
    [string]$Version = ""
  )
  $problems = @()

  $exeLeaf = ""
  $sigLeaf = ""
  if ([string]::IsNullOrWhiteSpace($ExePath) -or -not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    $problems += "缺少 NSIS 安装包"
  } else {
    $exeLeaf = Split-Path -Leaf $ExePath
  }
  if ([string]::IsNullOrWhiteSpace($SigPath) -or -not (Test-Path -LiteralPath $SigPath -PathType Leaf)) {
    $problems += "缺少签名文件(.sig)"
  } else {
    $sigLeaf = Split-Path -Leaf $SigPath
  }

  if ($problems.Count -eq 0) {
    if (-not [string]::IsNullOrWhiteSpace($Version)) {
      if ((Get-RemoteAssetKind -Name $exeLeaf -Version $Version) -ne 'nsis') {
        $problems += "安装包不是本版本的远端资产名：$exeLeaf"
      }
      if ((Get-RemoteAssetKind -Name $sigLeaf -Version $Version) -ne 'nsis-sig') {
        $problems += "签名不是本版本的远端资产名：$sigLeaf"
      }
    }
    if ($sigLeaf -ne ($exeLeaf + ".sig")) {
      $problems += "签名与安装包不配对：$sigLeaf"
    }
  }

  return [pscustomobject]@{
    Ok       = ($problems.Count -eq 0)
    Problems = @($problems)
    ExeName  = $exeLeaf
    SigName  = $sigLeaf
  }
}
