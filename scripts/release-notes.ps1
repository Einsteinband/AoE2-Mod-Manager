# scripts/release-notes.ps1
# R204：从累计式 RELEASE_NOTES.md 中提取「当前版本」一段纯文本。
#
# 背景（D067）：
#   仓库里的 RELEASE_NOTES.md 是累计式档案，新版本段落追加在**顶部**，历史版本全部保留。
#   GitHub Release 正文与 latest.json 的 notes 只允许放当前版本，否则用户会把旧版本内容误认为新版本，
#   应用内更新通知面板也会把历史段落一起显示出来。
#
# 设计原则：
#   - 纯函数：只读文件，不做任何写入，不修改调用方状态；
#   - 不依赖固定行数、固定版本号、固定标题措辞（What's New / 更新内容 / Update Notes 均可）；
#   - 只认一级标题 `# vX.Y.Z`（`## vX.Y.Z - ...` 是版本内部的子标题，不是版本边界）；
#   - 找不到、重复、为空、版本号非法一律返回 Ok=$false，调用方必须阻断发布，绝不静默退回全文。

function Get-ReleaseNotesHeadingText {
  # 返回一级版本标题的文本部分；不是一级版本标题则返回 $null
  param([string]$Line)

  if ([string]::IsNullOrWhiteSpace($Line)) { return $null }
  # 只认行首单个 # 加空格的一级标题；`##` 及更深层级不参与版本边界判断
  if ($Line -notmatch '^#\s+(.+?)\s*$') { return $null }
  $text = $Matches[1].Trim()
  # 版本标题必须以 v?X.Y[.Z...] 开头，后面允许空白、破折号或直接结束
  if ($text -notmatch '^[vV]?\d+(\.\d+)+(\s|—|–|-|$)') { return $null }
  return $text
}

function Get-ReleaseNotesHeadingVersion {
  # 从一级版本标题文本中取出规范化版本号（去掉 v 前缀）
  param([string]$HeadingText)

  if ([string]::IsNullOrWhiteSpace($HeadingText)) { return "" }
  if ($HeadingText -match '^[vV]?(\d+(?:\.\d+)+)') { return $Matches[1] }
  return ""
}

function Get-ReleaseNotesSection {
  <#
    .SYNOPSIS
      取出 RELEASE_NOTES.md 中指定版本的完整区段（含版本标题行，不含下一个版本及其后的任何内容）。
    .DESCRIPTION
      返回对象字段：
        Ok          是否成功
        Version     规范化后的请求版本
        HeaderLine  命中的版本标题原文
        StartLine   标题行行号（1 起）
        EndLine     区段最后一行行号（1 起，已去掉段尾分隔线与空行）
        Text        区段 Markdown（`\n` 换行，保留内部标题、列表与空行）
        ErrorCode   E_NOTES_* 错误码
        Error       人类可读原因
      错误码：
        E_NOTES_VERSION           请求的版本号不合法
        E_NOTES_MISSING           日志文件不存在
        E_NOTES_EMPTY             日志文件为空
        E_NOTES_SECTION_MISSING   找不到该版本的一级标题（含标题格式异常，例如 `## v1.0.0`）
        E_NOTES_SECTION_DUPLICATE 同一版本出现多个一级标题，无法确定边界
        E_NOTES_SECTION_EMPTY     标题存在但正文为空
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][string]$Version
  )

  $result = [pscustomobject]@{
    Ok         = $false
    Version    = ""
    HeaderLine = ""
    StartLine  = 0
    EndLine    = 0
    Text       = ""
    ErrorCode  = ""
    Error      = ""
  }

  $ver = ([string]$Version).Trim()
  if ($ver -match '^[vV]') { $ver = $ver.Substring(1) }
  $result.Version = $ver
  if ($ver -notmatch '^\d+(\.\d+){2,}$') {
    $result.ErrorCode = 'E_NOTES_VERSION'
    $result.Error = "版本号不合法：$Version"
    return $result
  }

  if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
    $result.ErrorCode = 'E_NOTES_MISSING'
    $result.Error = "找不到更新日志文件：$Path"
    return $result
  }

  $raw = Get-Content -LiteralPath $Path -Raw -Encoding UTF8
  if ([string]::IsNullOrWhiteSpace($raw)) {
    $result.ErrorCode = 'E_NOTES_EMPTY'
    $result.Error = "更新日志文件为空：$Path"
    return $result
  }

  $normalized = $raw.Replace("`r`n", "`n").Replace("`r", "`n")
  $lines = @($normalized.Split("`n"))
  if ($lines.Count -eq 0) {
    $result.ErrorCode = 'E_NOTES_EMPTY'
    $result.Error = "更新日志文件为空：$Path"
    return $result
  }

  $starts = New-Object System.Collections.ArrayList
  for ($i = 0; $i -lt $lines.Count; $i++) {
    $heading = Get-ReleaseNotesHeadingText -Line ([string]$lines[$i])
    if ($null -eq $heading) { continue }
    if ((Get-ReleaseNotesHeadingVersion -HeadingText $heading) -eq $ver) { [void]$starts.Add($i) }
  }

  if ($starts.Count -eq 0) {
    $result.ErrorCode = 'E_NOTES_SECTION_MISSING'
    $result.Error = "更新日志中找不到 v$ver 的一级标题（`# v$ver …`）；标题缺失或格式异常都不允许退回全文"
    return $result
  }
  if ($starts.Count -gt 1) {
    $result.ErrorCode = 'E_NOTES_SECTION_DUPLICATE'
    $result.Error = "更新日志中出现 $($starts.Count) 个 v$ver 一级标题（行号：" + ((@($starts) | ForEach-Object { [string]($_ + 1) }) -join ", ") + "），无法确定区段边界"
    return $result
  }

  $start = [int]$starts[0]
  $end = $lines.Count - 1
  for ($j = $start + 1; $j -lt $lines.Count; $j++) {
    if ($null -ne (Get-ReleaseNotesHeadingText -Line ([string]$lines[$j]))) { $end = $j - 1; break }
  }

  # 段尾的分隔线（---）与空行不属于正文
  $last = $end
  while ($last -gt $start) {
    $t = ([string]$lines[$last]).Trim()
    if ($t -eq "" -or $t -match '^-{3,}$') { $last--; continue }
    break
  }

  $hasBody = $false
  for ($k = $start + 1; $k -le $last; $k++) {
    $t = ([string]$lines[$k]).Trim()
    if ($t -ne "" -and $t -notmatch '^-{3,}$') { $hasBody = $true; break }
  }
  if (-not $hasBody) {
    $result.ErrorCode = 'E_NOTES_SECTION_EMPTY'
    $result.Error = "v$ver 的区段没有正文内容（第 $($start + 1) 行之后为空）"
    return $result
  }

  $sectionLines = @()
  for ($k = $start; $k -le $last; $k++) { $sectionLines += ([string]$lines[$k]).TrimEnd() }
  $text = ($sectionLines -join "`n").Trim()

  $result.Ok = $true
  $result.HeaderLine = ([string]$lines[$start]).Trim()
  $result.StartLine = $start + 1
  $result.EndLine = $last + 1
  $result.Text = $text
  return $result
}

function Assert-ReleaseNotesSection {
  <#
    .SYNOPSIS
      取当前版本区段，失败时直接抛出（发布流程用：绝不允许退回整份文件）。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Path,
    [Parameter(Mandatory = $true)][string]$Version
  )

  $section = Get-ReleaseNotesSection -Path $Path -Version $Version
  if (-not $section.Ok) {
    throw ("[$($section.ErrorCode)] " + $section.Error)
  }
  return $section
}
