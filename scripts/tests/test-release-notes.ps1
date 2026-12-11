#requires -Version 5.1
<#
  R204：scripts/release-notes.ps1 的定向测试（纯临时夹具，不读真实仓库的 RELEASE_NOTES.md）。

  覆盖：
    - v0.6.3 只提取 v0.6.3；v0.6.2 只提取 v0.6.2；
    - 同一版本内「英文 What's New + 中文 更新内容」两段都保留；
    - 不包含任何历史版本标题与正文；
    - 只有一个版本的文件正常提取；
    - 当前版本不存在 / 区段为空 / 标题格式异常 / 版本重复 都必须明确失败，绝不退回全文；
    - 提取前后原始文件字节不变。

  用法：powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/test-release-notes.ps1
  退出码：0 全部通过；1 有失败。
#>
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$scriptPath = Join-Path $root "scripts\release-notes.ps1"
if (-not (Test-Path -LiteralPath $scriptPath)) { throw "找不到被测脚本：$scriptPath" }
. $scriptPath

$work = Join-Path $env:TEMP ("r204-release-notes-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $work -Force | Out-Null
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

$script:passed = 0
$script:failed = 0

function Check {
  param([string]$Name, [bool]$Ok, [string]$Detail = "")
  if ($Ok) {
    $script:passed++
    Write-Host ("  [PASS] " + $Name) -ForegroundColor Green
  } else {
    $script:failed++
    Write-Host ("  [FAIL] " + $Name + $(if ($Detail) { " -> " + $Detail } else { "" })) -ForegroundColor Red
  }
}

function Write-Fixture {
  param([string]$Name, [string]$Text)
  $path = Join-Path $work $Name
  $dir = Split-Path -Parent $path
  if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
  [IO.File]::WriteAllText($path, $Text, $utf8NoBom)
  return $path
}

function Get-FileSha {
  param([string]$Path)
  return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
}

Write-Host "== R204 Release Notes 当前版本提取 =="

# ---- 通用夹具：三个版本，英前中后 ----
$threeVersions = @'
# v0.6.3 — 2026-12-11

## v0.6.3 - What's New

- **Galleries:** Browse official screenshots with previous / next navigation.

## v0.6.3 - 更新内容

- **图片图集：** 可直接浏览官网截图，并支持上一张 / 下一张切换。

---

# v0.6.2 — 2026-11-30

## v0.6.2 - What's New

- **Background Sync:** loop until all details are cached.

## v0.6.2 - 更新内容

- **后台同步：** 自动连续运行直到全量完成。

---

# v0.6.1 — 2026-11-29

## v0.6.1 - What's New

- **Index Fully Local:** sorting works offline.
'@

$fixture = Write-Fixture -Name "three-versions.md" -Text $threeVersions
$hashBefore = Get-FileSha $fixture

# ---- 1. v0.6.3 ----
Write-Host ""
Write-Host "[1] 提取 v0.6.3"
$r = Get-ReleaseNotesSection -Path $fixture -Version "0.6.3"
Check "提取成功" ($r.Ok) ($r.ErrorCode + " " + $r.Error)
Check "标题为 v0.6.3 一级标题" ($r.HeaderLine -eq "# v0.6.3 — 2026-12-11") $r.HeaderLine
Check "包含英文 What's New 与条目" (($r.Text -match "## v0\.6\.3 - What's New") -and ($r.Text -match "Galleries:"))
Check "包含中文 更新内容 与条目" (($r.Text -match "## v0\.6\.3 - 更新内容") -and ($r.Text -match "图片图集"))
Check "不包含 v0.6.2 任何内容" (-not ($r.Text -match "v0\.6\.2") -and -not ($r.Text -match "Background Sync") -and -not ($r.Text -match "后台同步"))
Check "不包含 v0.6.1 任何内容" (-not ($r.Text -match "v0\.6\.1") -and -not ($r.Text -match "Index Fully Local"))
Check "不含历史版本一级标题" (-not ($r.Text -match "(?m)^#\s+v?0\.6\.[12]"))
Check "段尾分隔线不计入正文" (-not ($r.Text.TrimEnd() -match "(?m)^-{3,}$")) ("结尾：" + $r.Text.Substring([Math]::Max(0, $r.Text.Length - 20)))
Check "正文以中文条目结尾" ($r.Text.TrimEnd().EndsWith("下一张切换。")) $r.Text.Substring([Math]::Max(0, $r.Text.Length - 30))
Check "区段行号落在第一段内" (($r.StartLine -eq 1) -and ($r.EndLine -lt 20)) ("start=$($r.StartLine) end=$($r.EndLine)")
Check "版本号 v 前缀可省略 / 大小写不敏感" ((Get-ReleaseNotesSection -Path $fixture -Version "v0.6.3").Ok -and (Get-ReleaseNotesSection -Path $fixture -Version "V0.6.3").Ok)

# ---- 2. v0.6.2 ----
Write-Host ""
Write-Host "[2] 提取 v0.6.2"
$r2 = Get-ReleaseNotesSection -Path $fixture -Version "0.6.2"
Check "提取成功" ($r2.Ok) ($r2.ErrorCode + " " + $r2.Error)
Check "包含 v0.6.2 中英两段" (($r2.Text -match "Background Sync") -and ($r2.Text -match "后台同步"))
Check "不包含 v0.6.3 内容" (-not ($r2.Text -match "v0\.6\.3") -and -not ($r2.Text -match "Galleries"))
Check "不包含 v0.6.1 内容" (-not ($r2.Text -match "v0\.6\.1") -and -not ($r2.Text -match "Index Fully Local"))

# ---- 3. 单版本文件 ----
Write-Host ""
Write-Host "[3] 只有一个版本的文件"
$single = Write-Fixture -Name "single.md" -Text @'
# v0.5.9 — 2026-11-23

## v0.5.9 - What's New

- **Only entry:** single version file.

---
'@
$r3 = Get-ReleaseNotesSection -Path $single -Version "0.5.9"
Check "单版本提取成功" ($r3.Ok) ($r3.ErrorCode + " " + $r3.Error)
Check "单版本内容完整且无尾部分隔线" (($r3.Text -match "Only entry") -and -not ($r3.Text.TrimEnd() -match "(?m)^-{3,}$"))

# ---- 4. 失败场景必须明确报错，绝不退回全文 ----
Write-Host ""
Write-Host "[4] 边界与失败场景"
$r4 = Get-ReleaseNotesSection -Path $fixture -Version "9.9.9"
Check "版本不存在时失败" ((-not $r4.Ok) -and ($r4.ErrorCode -eq "E_NOTES_SECTION_MISSING")) ($r4.ErrorCode)
Check "版本不存在时不返回任何正文" ([string]::IsNullOrEmpty($r4.Text))

$emptySection = Write-Fixture -Name "empty-section.md" -Text @'
# v0.6.3 — 2026-12-11

---

# v0.6.2 — 2026-11-30

- **Old:** entry.
'@
$r5 = Get-ReleaseNotesSection -Path $emptySection -Version "0.6.3"
Check "区段为空时失败" ((-not $r5.Ok) -and ($r5.ErrorCode -eq "E_NOTES_SECTION_EMPTY")) ($r5.ErrorCode)
Check "区段为空时不返回全文" (-not ($r5.Text -match "Old:"))

$malformed = Write-Fixture -Name "malformed-heading.md" -Text @'
## v0.6.3 - What's New

- **Wrong level:** this heading is level two, not a version heading.

# v0.6.2 — 2026-11-30

- **Old:** entry.
'@
$r6 = Get-ReleaseNotesSection -Path $malformed -Version "0.6.3"
Check "标题层级异常时失败" ((-not $r6.Ok) -and ($r6.ErrorCode -eq "E_NOTES_SECTION_MISSING")) ($r6.ErrorCode)
Check "标题异常时不静默返回全文" ([string]::IsNullOrEmpty($r6.Text))

$duplicate = Write-Fixture -Name "duplicate.md" -Text @'
# v0.6.3 — 2026-12-11

- **A:** first block.

# v0.6.3 — 2026-12-12

- **B:** second block.
'@
$r7 = Get-ReleaseNotesSection -Path $duplicate -Version "0.6.3"
Check "重复版本标题时失败" ((-not $r7.Ok) -and ($r7.ErrorCode -eq "E_NOTES_SECTION_DUPLICATE")) ($r7.ErrorCode)

$r8 = Get-ReleaseNotesSection -Path (Join-Path $work "not-exist.md") -Version "0.6.3"
Check "文件不存在时失败" ((-not $r8.Ok) -and ($r8.ErrorCode -eq "E_NOTES_MISSING")) ($r8.ErrorCode)

$r9 = Get-ReleaseNotesSection -Path $fixture -Version "0.6"
Check "版本号不合法时失败" ((-not $r9.Ok) -and ($r9.ErrorCode -eq "E_NOTES_VERSION")) ($r9.ErrorCode)

try {
  $null = Assert-ReleaseNotesSection -Path $fixture -Version "9.9.9"
  Check "Assert 版本缺失时抛出" $false "没有抛异常"
} catch {
  Check "Assert 版本缺失时抛出" ($_.Exception.Message -match "E_NOTES_SECTION_MISSING") $_.Exception.Message
}

# ---- 5. 原始文件不被改写 ----
Write-Host ""
Write-Host "[5] 原始文件保持不变"
$hashAfter = Get-FileSha $fixture
Check "多次提取后文件 SHA256 不变" ($hashBefore -eq $hashAfter) ($hashBefore + " -> " + $hashAfter)
Check "提取不改写其他夹具" ((Get-Content -LiteralPath $single -Raw -Encoding UTF8) -match "Only entry")

Write-Host ""
if ($script:failed -eq 0) {
  Write-Host ("== 结果：passed=$($script:passed) failed=$($script:failed) ==") -ForegroundColor Green
  Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
  exit 0
} else {
  Write-Host ("== 结果：passed=$($script:passed) failed=$($script:failed) ==") -ForegroundColor Red
  Write-Host ("夹具保留在：" + $work) -ForegroundColor DarkGray
  exit 1
}
