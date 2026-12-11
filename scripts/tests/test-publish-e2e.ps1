# scripts/tests/test-publish-e2e.ps1
# R194：publish.ps1 决策的隔离端到端测试（只跑 -DryRun）。
#
# 在 %TEMP% 下造一个「假项目 + 假远端」，把 publish.ps1 与 scripts 复制进去，
# 用 -Root 指向它，验证：
#   1. Release Commit 门禁：业务源码一律中止，只有发布专属文件才允许提交；
#   2. 无法归类的文件 / 手动暂存 如实中止；
#   3. 干净工作区 + 领先提交：复用 HEAD、不创建 Release Commit、显示待推送提交数；
#   4. 分支保护：feature 分支与 detached HEAD 都中止；
#   5. DryRun 零副作用（HEAD、工作区、暂存区、产物、标签全部不变）。
# 不构建、不联网、不提交、不推送。

$ErrorActionPreference = "Continue"

$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$passed = 0
$failed = 0

function Check {
  param([string]$Name, [bool]$Ok, [string]$Detail = "")
  if ($Ok) { $script:passed++; Write-Host "  [PASS] $Name" }
  else { $script:failed++; Write-Host "  [FAIL] $Name" -ForegroundColor Red; if ($Detail) { Write-Host "         $Detail" -ForegroundColor DarkGray } }
}

function G { param([string]$Dir, [string[]]$GitArgs) $out = & git -C $Dir @GitArgs 2>&1; return [pscustomobject]@{ Code = $LASTEXITCODE; Text = (@($out) | ForEach-Object { [string]$_ }) -join "`n" } }

function Write-File {
  param([string]$Dir, [string]$Rel, [string]$Content)
  $full = Join-Path $Dir $Rel
  $parent = Split-Path -Parent $full
  if ($parent -and -not (Test-Path $parent)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
  [IO.File]::WriteAllText($full, $Content, (New-Object System.Text.UTF8Encoding($false)))
}

function Invoke-Dry {
  param([string]$Dir)
  $out = & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Dir "publish.ps1") -Root $Dir -DryRun 2>&1
  return [pscustomobject]@{ Code = $LASTEXITCODE; Text = ((@($out) | ForEach-Object { [string]$_ }) -join "`n") }
}

Write-Host "== R194 DryRun 端到端隔离测试 =="

$tmp = Join-Path $env:TEMP ("r194-e2e-" + [guid]::NewGuid().ToString('N').Substring(0, 6))
New-Item -ItemType Directory -Path $tmp -Force | Out-Null
$bare = "$tmp-origin.git"
$null = & git init -q --bare $bare 2>&1

# ---- 假项目骨架 ----
Write-File $tmp "package.json" ('{ "name": "fake", "version": "0.6.3", "scripts": { "tauri": "tauri", "portable": "echo portable" } }')
Write-File $tmp "src-tauri/tauri.conf.json" ('{ "productName": "Fake App", "version": "0.6.3", "bundle": { "targets": ["nsis"] } }')
Write-File $tmp "src-tauri/Cargo.toml" ("[package]`nname = `"fake`"`nversion = `"0.6.3`"`n")
Write-File $tmp "src-tauri/tauri.updater.conf.json" ('{ "bundle": { "createUpdaterArtifacts": true } }')
Write-File $tmp ".gitignore" ("latest.json`ndist-portable/`nsrc-tauri/target/`n")
Write-File $tmp "README.md" "# fake"
Write-File $tmp "RELEASE_NOTES.md" ("# v0.6.4 - New`n`n## v0.6.4 - What's New`n`n- **Fake:** 0.6.4 entry.`n`n---`n`n# v0.6.3 - New`n`n## v0.6.3 - What's New`n`n- **Fake:** 0.6.3 entry.`n")
Write-File $tmp "AGENTS.md" "local rules"
Write-File $tmp "publish.ps1" "# local publish stub"
Write-File $tmp "src/app.ts" "export const v = 1;"

New-Item -ItemType Directory -Path (Join-Path $tmp "scripts") -Force | Out-Null
foreach ($f in @("publish-guard.ps1", "publish-git.ps1", "publish-assets.ps1", "update-manifest.ps1", "release-notes.ps1")) {
  Copy-Item -LiteralPath (Join-Path $repo "scripts\$f") -Destination (Join-Path $tmp "scripts\$f") -Force
}
Copy-Item -LiteralPath (Join-Path $repo "publish.ps1") -Destination (Join-Path $tmp "publish.ps1") -Force

$null = & git -C $tmp init -q -b main 2>&1
$null = & git -C $tmp config user.email "test@example.invalid" 2>&1
$null = & git -C $tmp config user.name "E2E Test" 2>&1
$null = & git -C $tmp config core.autocrlf false 2>&1
$null = & git -C $tmp remote add origin $bare 2>&1
$null = & git -C $tmp add -- . 2>&1
$null = & git -C $tmp commit -q -m "init" 2>&1
$null = & git -C $tmp push -q origin HEAD:refs/heads/main 2>&1

# ===== 场景 A：未提交的业务源码必须阻止进入 Release Commit =====
Write-File $tmp "src/app.ts" "export const v = 2;"
Write-File $tmp "src/feature/new.ts" "export const f = 1;"
Write-File $tmp "docs/notes.md" "local doc"
Write-File $tmp "AGENTS.md" "local rules changed"

$headBefore = (G $tmp @("rev-parse", "HEAD")).Text.Trim()
$statusBefore = (G $tmp @("-c", "core.quotepath=false", "status", "--porcelain", "-uall")).Text
$tagsBefore = (G $tmp @("tag", "--list")).Text.Trim()

$a = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[A] 未提交业务源码"
Check "DryRun 退出码 0（只做模拟）" ($a.Code -eq 0)
Check "识别出未提交的开发修改" ($a.Text -match '发现未提交的开发修改')
Check "列出业务源码 src/app.ts" ($a.Text -match 'src/app\.ts')
Check "列出新增源码 src/feature/new\.ts" ($a.Text -match 'src/feature/new\.ts')
Check "提示先做独立 Git Commit" ($a.Text -match '请先完成对应任务的独立 Git Commit')
Check "不把源码当作待提交的发版文件" (-not ($a.Text -match '本次将纳入提交的文件（仅发布专属文件）：'))
Check "docs/ 仍按本地文件排除" ($a.Text -match '已排除的本地文件' -and $a.Text -match 'docs/notes\.md')
Check "阻断时不声称通过" (-not ($a.Text -match '结论：本地前置条件通过'))

# ===== 场景 B：无法归类的文件 =====
Write-File $tmp "unknown.bin" "x"
$b = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[B] 存在无法归类的文件"
Check "如实报告阻断：unknown.bin" (($b.Text -match '正式发布会在此中止') -and ($b.Text -match 'unknown\.bin'))
Check "阻断时不声称通过" (-not ($b.Text -match '结论：本地前置条件通过'))
Remove-Item -LiteralPath (Join-Path $tmp "unknown.bin") -Force

# ===== 场景 C：暂存区已有手动修改 =====
$null = & git -C $tmp add -- src/app.ts 2>&1
$c = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[C] 暂存区已有手动修改"
Check "识别出已有暂存并中止" ($c.Text -match '暂存区已有')
Check "暂存区未被清空" ((G $tmp @("diff", "--cached", "--name-only")).Text -match 'src/app\.ts')
$null = & git -C $tmp reset -q HEAD -- src/app.ts 2>&1

# 清理现场，回到干净工作区
Write-File $tmp "src/app.ts" "export const v = 1;"
Write-File $tmp "AGENTS.md" "local rules"
Remove-Item -LiteralPath (Join-Path $tmp "src/feature/new.ts") -Force
Remove-Item -LiteralPath (Join-Path $tmp "docs/notes.md") -Force
Check "现场已恢复干净" (((G $tmp @("-c", "core.quotepath=false", "status", "--porcelain", "-uall")).Text).Trim() -eq "")

# ===== 场景 B2 / B3：零字节未跟踪文件不再有任何按名字豁免 =====
Write-File $tmp "=ro" ""
$b2 = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[B2] 零字节未跟踪文件 =ro（不得按名字豁免）"
Check "被当作普通未知文件阻断" (($b2.Text -match '正式发布会在此中止') -and ($b2.Text -match '=ro'))
Check "不再输出「已识别并豁免」文案" (-not ($b2.Text -match '已识别并豁免'))
Check "DryRun 汇总不再列出已豁免遗留" (-not ($b2.Text -match '已豁免遗留'))
Check "阻断时不声称通过" (-not ($b2.Text -match '结论：本地前置条件通过'))
Check "=ro 保持零字节未被脚本改写" ((Get-Item -LiteralPath (Join-Path $tmp "=ro")).Length -eq 0)
Check "=ro 未被暂存" (((G $tmp @("diff", "--cached", "--name-only")).Text).Trim() -eq "")

Write-File $tmp "=ro" "x"
$b3 = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[B3] 非零字节的 =ro"
Check "非零字节的同名文件同样阻断" (($b3.Text -match '正式发布会在此中止') -and ($b3.Text -match '=ro'))
Check "阻断时不声称通过" (-not ($b3.Text -match '结论：本地前置条件通过'))
Remove-Item -LiteralPath (Join-Path $tmp "=ro") -Force

# ===== 场景 B4：更新日志缺少当前版本必须阻断（R204）=====
Write-File $tmp "RELEASE_NOTES.md" ("# v0.6.1 - New`n`n- **Fake:** 0.6.1 entry.`n")
$b4 = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[B4] RELEASE_NOTES.md 缺当前版本 v0.6.3"
Check "如实报告提取失败" ($b4.Text -match 'Release 正文无法从 RELEASE_NOTES\.md 提取 v0\.6\.3 区段')
Check "阻断进入结论" ($b4.Text -match '正式发布会在此中止')
Check "阻断时不声称通过" (-not ($b4.Text -match '结论：本地前置条件通过'))
Write-File $tmp "RELEASE_NOTES.md" ("# v0.6.4 - New`n`n## v0.6.4 - What's New`n`n- **Fake:** 0.6.4 entry.`n`n---`n`n# v0.6.3 - New`n`n## v0.6.3 - What's New`n`n- **Fake:** 0.6.3 entry.`n")

# ===== 场景 D：干净工作区 + 领先两个日常提交 =====
Write-File $tmp "src/feature.ts" "export const a = 1;"
$null = & git -C $tmp add -- src/feature.ts 2>&1
$null = & git -C $tmp commit -q -m "feat: 新增 feature 模块" 2>&1
Write-File $tmp "src/feature.ts" "export const a = 2;"
$null = & git -C $tmp add -- src/feature.ts 2>&1
$null = & git -C $tmp commit -q -m "fix: 修正 feature 初值" 2>&1

$headD = (G $tmp @("rev-parse", "HEAD")).Text.Trim()
$d = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[D] 干净工作区 + 领先 2 个提交"
Check "DryRun 退出码 0" ($d.Code -eq 0)
Check "明确复用 HEAD、不创建 Release Commit" ($d.Text -match '复用当前 HEAD，不创建 Release Commit')
Check "显示将推送 2 个本地提交" ($d.Text -match '2 个本地提交')
Check "分支推送决策为 push" ($d.Text -match '分支推送决策\s+：push')
Check "本地前置条件通过" ($d.Text -match '结论：本地前置条件通过')
Check "Release 正文只取当前版本区段" ($d.Text -match '更新日志：v0\.6\.3 段 \d+ 字符（已排除历史版本）')
Check "DryRun 未移动 HEAD" (((G $tmp @("rev-parse", "HEAD")).Text.Trim()) -eq $headD)
Check "DryRun 未创建标签" (((G $tmp @("tag", "--list")).Text.Trim()) -eq $tagsBefore)
Check "DryRun 未生成 latest.json" (-not (Test-Path (Join-Path $tmp "latest.json")))

# ===== 场景 E：只有发布专属文件改动 =====
Write-File $tmp "package.json" ('{ "name": "fake", "version": "0.6.4", "scripts": { "tauri": "tauri", "portable": "echo portable" } }')
Write-File $tmp "src-tauri/tauri.conf.json" ('{ "productName": "Fake App", "version": "0.6.4", "bundle": { "targets": ["nsis"] } }')
Write-File $tmp "src-tauri/Cargo.toml" ("[package]`nname = `"fake`"`nversion = `"0.6.4`"`n")
$e = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[E] 仅三处版本文件"
Check "显示将要创建 Release Commit" ($e.Text -match '预计 Release Commit：chore: release v0\.6\.4（3 个发布专属文件）')
Check "不把版本文件当成违规" (-not ($e.Text -match '发现未提交的开发修改'))
Check "本地前置条件通过" ($e.Text -match '结论：本地前置条件通过')

# ===== 场景 F：版本已打标签但仍有发布专属文件改动 =====
$null = & git -C $tmp tag v0.6.4 2>&1
$f = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[F] 当前版本已打标签但仍有改动"
Check "提示需要先提升版本号" ($f.Text -match '请先提升版本号')
Check "阻断时不声称通过" (-not ($f.Text -match '结论：本地前置条件通过'))

# ===== 场景 G：feature 分支 =====
$null = & git -C $tmp checkout -q -b "feature-x" 2>&1
$g = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[G] feature 分支"
Check "分支保护命中并点名分支" ($g.Text -match '当前分支为 feature-x')
Check "分支阻断进入结论" (($g.Text -match '正式发布会在此中止') -and ($g.Text -match '分支保护：'))
Check "阻断时不声称通过" (-not ($g.Text -match '结论：本地前置条件通过'))

# ===== 场景 H：detached HEAD =====
$null = & git -C $tmp checkout -q --detach 2>&1
$h = Invoke-Dry -Dir $tmp
Write-Host ""
Write-Host "[H] detached HEAD"
Check "识别 detached HEAD 并中止" ($h.Text -match 'detached HEAD')
Check "阻断时不声称通过" (-not ($h.Text -match '结论：本地前置条件通过'))

# 清理
foreach ($d in @($tmp, $bare)) {
  if (Test-Path -LiteralPath $d) { Remove-Item -LiteralPath $d -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Host ""
if ($failed -eq 0) {
  Write-Host "== 结果：passed=$passed failed=$failed ==" -ForegroundColor Green
  exit 0
} else {
  Write-Host "== 结果：passed=$passed failed=$failed ==" -ForegroundColor Red
  exit 1
}
