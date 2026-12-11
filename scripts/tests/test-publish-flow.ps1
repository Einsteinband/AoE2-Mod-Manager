# scripts/tests/test-publish-flow.ps1
# R194：publish.ps1 一键发版流程的结构性定向测试（零副作用：不构建、不联网、不动 Git）。
#
# 目的：静态锁定 R194 的发布契约：
#   1. 分支保护：必须是 main，feature / detached / 取不到一律中止，且先于任何 Git 写操作与构建；
#   2. 远端刷新：正式运行先 git fetch origin main，DryRun 不 fetch；
#   3. Release Commit 门禁：只允许发布专属文件，业务源码一律中止，无绕过开关；
#   4. Tag 时序：构建与产物验证成功之后才创建/推送 Tag；
#   5. 自动提交：按显式路径暂存 → 核对 → 内容扫描 → 提交 → 推送 → 校验远端；
#      全程禁止 git add . / -A / --all，禁止破坏性 Git、强推、移动标签；
#   6. 代理：不硬编码端口，显式才设置且退出恢复；
#   7. DryRun：按实际计划输出，零副作用（不 fetch / 不构建 / 不写文件 / 不动 Git / 不改环境变量）。

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$publishPath = Join-Path $root "publish.ps1"
$gitignorePath = Join-Path $root ".gitignore"
$guardPath = Join-Path $root "scripts\publish-guard.ps1"
$gitPath = Join-Path $root "scripts\publish-git.ps1"
$assetsPath = Join-Path $root "scripts\publish-assets.ps1"

$passed = 0
$failed = 0

function Check {
  param([string]$Name, [bool]$Ok, [string]$Detail = "")
  if ($Ok) {
    $script:passed++
    Write-Host "  [PASS] $Name"
  } else {
    $script:failed++
    Write-Host "  [FAIL] $Name" -ForegroundColor Red
    if ($Detail) { Write-Host "         $Detail" -ForegroundColor DarkGray }
  }
}

Write-Host "== R194 publish.ps1 结构性测试 =="

foreach ($f in @($publishPath, $guardPath, $gitPath, $assetsPath)) {
  if (-not (Test-Path -LiteralPath $f -PathType Leaf)) {
    Write-Host "缺少 $f，测试中止。" -ForegroundColor Red
    exit 2
  }
}

$text = [IO.File]::ReadAllText($publishPath, [Text.UTF8Encoding]::new($false))
$bytes = [IO.File]::ReadAllBytes($publishPath)
$hasBom = ($bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF)

$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($publishPath, [ref]$null, [ref]$parseErrors)
Check "publish.ps1 语法可解析" ($null -eq $parseErrors -or $parseErrors.Count -eq 0) `
  ($(if ($parseErrors) { ($parseErrors | ForEach-Object { "L$($_.Extent.StartLineNumber): $($_.Message)" }) -join "; " } else { "" }))
Check "publish.ps1 为 UTF-8 带 BOM（PS 5.1 解析中文）" $hasBom

# ===== 1. 分支保护（P0-1）=====
Write-Host ""
Write-Host "[1] 分支保护"

Check "调用 Get-GitCurrentBranch" ($text -match 'Get-GitCurrentBranch\s+-Root')
Check "调用 Resolve-BranchGuard" ($text -match 'Resolve-BranchGuard\s+-BranchName')
Check "分支不通过时进入阻断清单" ($text -match '分支保护：')
Check "分支检查先于工作区盘点" `
  (($text.IndexOf('正在检查当前分支', [StringComparison]::Ordinal) -gt 0) -and `
   ($text.IndexOf('正在检查当前分支', [StringComparison]::Ordinal) -lt $text.IndexOf('正在盘点工作区改动', [StringComparison]::Ordinal)))
Check "不自动切换分支（无 git checkout / switch 分支）" `
  ((-not ($text -match '(?m)^\s*(?:&\s*)?git\s+checkout\b')) -and (-not ($text -match '(?m)^\s*(?:&\s*)?git\s+switch\b')))
Check "不依赖原始 HEAD:refs/heads/main 绕过分支检查（有分支断言）" ($text -match '只允许在 \$RequiredBranch 上发布|Resolve-BranchGuard')
Check "publish-guard 内分支默认要求 main" `
  ([IO.File]::ReadAllText($guardPath, [Text.UTF8Encoding]::new($false)) -match "RequiredBranch = 'main'")

# ===== 2. 远端刷新（P0-2）=====
Write-Host ""
Write-Host "[2] 远端 main 刷新"

Check "调用 Sync-RemoteMain" ($text -match 'Sync-RemoteMain\s+-Root')
Check "刷新失败即中止（不退回旧状态）" ($text -match '不会退回使用过期的远端状态')
Check "刷新后仍缺 origin/main 时中止" ($text -match '刷新后仍找不到 origin/main')
Check "-NoPushSource 跳过刷新" ($text -match '-NoPushSource：跳过 git fetch')
Check "保留快进推送判定 Resolve-BranchPushAction" ($text -match 'Resolve-BranchPushAction')
Check "保留远端 main 回读校验" ($text -match '正在校验远端 main')
$gitHelper = [IO.File]::ReadAllText($gitPath, [Text.UTF8Encoding]::new($false))
Check "fetch 只刷新 origin/main 且不加 +（非快进即失败）" `
  (($gitHelper -match 'refs/heads/main:refs/remotes/origin/main') -and (-not ($gitHelper -match '\+refs/heads/main:refs/remotes/origin/main')))
Check "封装内无 setx / 无系统环境变量写入" `
  ((-not ($gitHelper -match '(?i)\bsetx\b')) -and (-not ($gitHelper -match 'SetEnvironmentVariable')))

# ===== 3. Release Commit 门禁（P0-3）=====
Write-Host ""
Write-Host "[3] Release Commit 范围门禁"

Check "调用 Resolve-ReleaseCommitPolicy" ($text -match 'Resolve-ReleaseCommitPolicy\s+-Entries')
Check "门禁在暂存之前执行" `
  (($text.IndexOf('Resolve-ReleaseCommitPolicy', [StringComparison]::Ordinal) -gt 0) -and `
   ($text.IndexOf('Resolve-ReleaseCommitPolicy', [StringComparison]::Ordinal) -lt $text.IndexOf('正在暂存本次发布专属文件', [StringComparison]::Ordinal)))
Check "违规时进入阻断清单" ($text -match '发现未提交的开发修改')
Check "提示先做独立提交" ($text -match '请先完成对应任务的独立 Git Commit')
Check "无绕过开关（-AllowDirtySource 等）" `
  ((-not ($text -match 'AllowDirtySource')) -and (-not ($text -match 'SkipGate')) -and (-not ($text -match 'IgnoreReleaseCommitPolicy')))
Check "只暂存门禁允许的路径" (($text -match 'Invoke-GitStagePaths -Root \$root -Paths \$policy\.AllowedPaths') -and (-not ($text -match 'Invoke-GitStagePaths[^\r\n]*\$plan\.IncludePaths')))
Check "无 git add ." (-not ($text -match '(?m)^\s*(?:&\s*)?git\s+add\s+\.\s*$'))
Check "无 git add -A / --all" (-not ($text -match '(?m)^\s*(?:&\s*)?git\s+add[^\r\n]*(\s-A\b|\s--all\b)'))
Check "暂存后核对暂存区与计划" ($text -match '暂存区与计划不一致')
Check "提交前做内容安全扫描" ($text -match 'Test-StagedContentSafety')
Check "安全扫描失败即中止" ($text -match '暂存区安全扫描未通过')
Check "已有手动暂存时中止" ($text -match '暂存区已有')
Check "调用 Get-ReleaseFilePlan" ($text -match 'Get-ReleaseFilePlan')

# ===== 4. Tag 时序（P1-1）=====
Write-Host ""
Write-Host "[4] Tag 时序"

$iBuild = $text.IndexOf('& npm run tauri -- build --config $overlayConfig', [StringComparison]::Ordinal)
$iSig = $text.IndexOf('构建完成但找不到签名文件', [StringComparison]::Ordinal)
$iTag = $text.IndexOf('New-GitTagAt', [StringComparison]::Ordinal)
$iPushTag = $text.IndexOf('Push-GitRefs -Root $root -RefSpecs @("refs/tags/$tag")', [StringComparison]::Ordinal)
$iRecover = $text.IndexOf('构建与产物验证通过，正在处理标签', [StringComparison]::Ordinal)

Check "定位到构建步骤" ($iBuild -gt 0)
Check "定位到 Tag 创建步骤" ($iTag -gt 0)
Check "Tag 创建在构建之后" ($iTag -gt $iBuild) "build=$iBuild tag=$iTag"
Check "Tag 创建在 .sig 校验之后" ($iTag -gt $iSig) "sig=$iSig tag=$iTag"
Check "Tag 推送在 Tag 创建之后" ($iPushTag -gt $iTag) "tag=$iTag pushTag=$iPushTag"
Check "构建失败提示 Tag 未创建" ($text -match 'Tag 尚未创建')
Check "Tag 创建前有显式的产物验证完成提示" ($iRecover -gt 0)
Check "无 git tag -f / 移动标签" ((-not ($text -match 'tag[^\r\n]*-f\b')) -and (-not ($text -match 'tag[^\r\n]*--force')))
Check "Tag 不一致时中止而非覆盖" ($text -match '脚本不会移动已有标签')
Check "远端标签不一致时中止" ($text -match '脚本不会覆盖或移动远端标签')
Check "推送标签后 ls-remote 校验" (($text -match '正在校验远端标签') -and ($text.IndexOf('正在校验远端标签', [StringComparison]::Ordinal) -lt $text.IndexOf('gh release create $tag', [StringComparison]::Ordinal)))

# ===== 5. 关键步骤顺序 =====
Write-Host ""
Write-Host "[5] 步骤顺序"

$landmarks = [ordered]@{
  "版本一致性校验"   = "正在校验版本号一致性"
  "分支保护"         = "正在检查当前分支"
  "工作区盘点"       = "正在盘点工作区改动"
  "DryRun 只读模拟"  = "DryRun 只读模拟结果"
  "刷新远端 main"    = "正在刷新 origin/main"
  "远端标签检查"     = "正在检查远端标签"
  "Release 预检"     = "正在检查远端 Release"
  "显式暂存"         = "正在暂存本次发布专属文件"
  "提交"             = "Invoke-GitCommit"
  "推送分支"         = 'Push-GitRefs -Root $root -RefSpecs @("HEAD:refs/heads/main")'
  "校验远端 main"    = "正在校验远端 main"
  "签名构建"         = '& npm run tauri -- build --config $overlayConfig'
  "缺 .sig 即中止"   = "构建完成但找不到签名文件"
  "生成校验清单"     = "-Mode generate"
  "Portable 复用产物" = "& npm run portable -- -NoBuild"
  "构建后复检"       = "构建后工作区仍干净"
  "创建标签"         = "New-GitTagAt"
  "推送标签"         = 'Push-GitRefs -Root $root -RefSpecs @("refs/tags/$tag")'
  "校验远端标签"     = "正在校验远端标签"
  "创建 Draft"       = "gh release create `$tag --draft --verify-tag"
  "上传缺失资产"     = "gh release upload `$tag `$asset.Path"
  "资产缺失检查"     = "`$stillMissing.Count -gt 0"
  "正式发布"         = "gh release edit `$tag --draft=false"
}

$lastIndex = -1
$lastName = ""
foreach ($name in $landmarks.Keys) {
  $needle = $landmarks[$name]
  $idx = $text.IndexOf($needle, [StringComparison]::Ordinal)
  if ($idx -lt 0) { Check "存在步骤：$name" $false "锚点未找到：$needle"; continue }
  Check "顺序正确：$lastName -> $name" ($idx -gt $lastIndex) "位置 $idx 不大于上一步 $lastIndex"
  $lastIndex = $idx
  $lastName = $name
}

# ===== 6. 恢复与不覆盖约束 =====
Write-Host ""
Write-Host "[6] 失败恢复与不覆盖"

Check "调用 Resolve-TagAction" ($text -match 'Resolve-TagAction\s+-Tag')
Check "调用 Resolve-ReleasePlan" ($text -match 'Resolve-ReleasePlan\s+-Tag')
Check "区分 Draft 与已正式发布" (($text -match "'draft'") -and ($text -match "'published'"))
Check "使用 --verify-tag" ($text -match '--verify-tag')
Check "无 --clobber 上传" (-not ($text -match '(?m)^\s*&[^\r\n]*--clobber'))
Check "无 gh release delete" (-not ($text -match 'gh\s+release\s+delete'))
Check "无破坏性 Git（reset --hard / clean / checkout / restore）" `
  ((-not ($text -match '(?m)^\s*(?:&\s*)?git\s+reset\s+--hard')) -and (-not ($text -match '(?m)^\s*(?:&\s*)?git\s+clean\b')) -and `
   (-not ($text -match '(?m)^\s*(?:&\s*)?git\s+checkout\b')) -and (-not ($text -match '(?m)^\s*(?:&\s*)?git\s+restore\b')))
Check "无强制推送" (-not ($text -match 'push[^\r\n]*--force'))
Check "推送失败可重跑" ($text -match '重跑会识别已有提交|重跑即可继续|重跑会识别已有标签')
Check "构建失败说明不重复创建 Release Commit" ($text -match '不会重复创建 Release Commit')
Check "资产清单包含 4 类" (($text -match 'What = "NSIS 安装包"') -and ($text -match 'What = "更新签名"') -and `
  ($text -match 'Name = "latest.json"') -and ($text -match 'What = "Portable ZIP"'))
Check ".sig 与 NSIS 同目录且由命名函数派生（R200）" `
  (($text -match '\$sigPath = Join-Path \$releaseAssetDir \$sigAssetName') -and `
   ($text -match '\$sigAssetName = Get-RemoteNsisSigAssetName -Version \$version'))
Check "产物存在性在 Tag 之前校验" ($text -match '发布产物缺失')

# ===== 7. DryRun 零副作用与按计划输出 =====
Write-Host ""
Write-Host "[7] DryRun"

$dryIf = $ast.FindAll({
  param($n)
  $n -is [System.Management.Automation.Language.IfStatementAst] -and $n.Extent.Text -match 'DryRun 只读模拟结果'
}, $true) | Select-Object -First 1

Check "定位到 DryRun 分支" ($null -ne $dryIf)
if ($dryIf) {
  $dryText = $dryIf.Extent.Text
  $dryCmds = @($dryIf.FindAll({
    param($n)
    $n -is [System.Management.Automation.Language.CommandAst] -and $n.GetCommandName() -in @('npm', '$gh', 'git')
  }, $true)).Count
  Check "DryRun 分支内无 npm / gh / git 调用" ($dryCmds -eq 0) "实际 $dryCmds 处"
  $dryFetch = @($dryIf.FindAll({
    param($n)
    $n -is [System.Management.Automation.Language.CommandAst] -and $n.GetCommandName() -eq 'Sync-RemoteMain'
  }, $true)).Count
  Check "DryRun 分支内不调用 Sync-RemoteMain（不 fetch）" ($dryFetch -eq 0) "实际 $dryFetch 处"
  Check "DryRun 分支内无文件写入" (-not ($dryText -match '(?i)Set-Content|Out-File|Add-Content|New-Item|WriteAllText|Remove-Item'))
  Check "DryRun 分支内无环境变量赋值" (-not ($dryText -match '\$env:(HTTP_PROXY|HTTPS_PROXY|ALL_PROXY|TAURI_SIGNING)'))
  Check "DryRun 显示 Release Commit 计划" ($dryText -match '预计 Release Commit')
  Check "DryRun 显示待推送提交数" ($dryText -match '待推送提交')
  Check "DryRun 明确正式运行会 fetch" ($dryText -match 'git fetch origin main 刷新远端状态')
  Check "DryRun 明确 Tag 在产物验证后才创建" ($dryText -match '产物全部验证通过后才创建本地 Tag')
  Check "DryRun 分支以 exitCode=0 结束" ($dryText -match '\$exitCode = 0')
}
Check "无提交时明确「复用当前 HEAD，不创建 Release Commit」" ($text -match '复用当前 HEAD，不创建 Release Commit')
Check "不再出现与实际不符的固定「预计 Commit：」字段" (-not ($text -match '预计 Commit\s+：'))
Check "DryRun 跳过说明包含 fetch" ($text -match 'DryRun 已跳过（需要网络）：git fetch')

# ===== 8. 代理 =====
Write-Host ""
Write-Host "[8] 代理配置"

Check "不再出现硬编码端口 10808 / 7897" (-not ($text -match '10808|7897'))
Check "存在显式 -ProxyUrl 分支" ($text -match 'if \(\$hasExplicitProxy -and -not \$DryRun\)')
Check "存在继承 HTTPS_PROXY 分支" ($text -match '继承当前进程 HTTPS_PROXY')
Check "存在直连分支" ($text -match '未设置代理，直连')
Check "代理在 finally 中恢复原值" (($text -match '(?s)finally\s*\{.*\$proxyApplied') -and ($text -match 'Set-Item\s+"Env:\$n"\s+\$old'))
Check "不永久写环境变量" ((-not ($text -match '(?i)\bsetx\b')) -and (-not ($text -match 'Environment\]::SetEnvironmentVariable\(')))

$proxyAssigns = $ast.FindAll({
  param($n)
  $n -is [System.Management.Automation.Language.AssignmentStatementAst] -and $n.Left.Extent.Text -match '^\$env:(HTTP_PROXY|HTTPS_PROXY|ALL_PROXY)$'
}, $true)
$allGuarded = $true
foreach ($a in $proxyAssigns) {
  $p = $a.Parent
  $guarded = $false
  while ($p) {
    if ($p -is [System.Management.Automation.Language.IfStatementAst] -and $p.Clauses[0].Item1.Extent.Text -match '-not \$DryRun') { $guarded = $true; break }
    $p = $p.Parent
  }
  if (-not $guarded) { $allGuarded = $false }
}
Check "代理赋值共 3 处且全部受 -not DryRun 守卫" (($proxyAssigns.Count -eq 3) -and $allGuarded) "赋值 $($proxyAssigns.Count) 处"

# ===== 9. 密钥安全与忽略规则 =====
Write-Host ""
Write-Host "[9] 密钥安全与忽略规则"

Check "签名环境变量在 finally 中清理" `
  (($text -match '(?s)finally\s*\{.*Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY') -and `
   ($text -match '(?s)finally\s*\{.*Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD'))
Check "不打印私钥环境变量" (-not ($text -match 'Write-Host[^\r\n]*TAURI_SIGNING_PRIVATE_KEY'))
Check "不打印口令环境变量" (-not ($text -match 'Write-Host[^\r\n]*TAURI_SIGNING_PRIVATE_KEY_PASSWORD'))
Check "密钥路径在仓库外的 LOCALAPPDATA" ($text -match 'AoE2ModManager\\updater')
Check "支持 -Root（便于隔离测试）" ($text -match '\[string\]\$Root = ""')
Check "单一出口 exit exitCode" (([regex]::Matches($text, '(?m)^exit\s+\$exitCode\s*$')).Count -eq 1)

$gitignore = [IO.File]::ReadAllText($gitignorePath, [Text.UTF8Encoding]::new($false))
Check ".gitignore 仍忽略 /publish.ps1" ($gitignore -match '(?m)^/publish\.ps1\s*$')
Check ".gitignore 忽略 /latest.json" ($gitignore -match '(?m)^/latest\.json\s*$')

Check "状态读取使用 -uall（未跟踪文件逐个列出）" ($gitHelper -match '"--porcelain",\s*"-uall"')
Check "暂存封装拒绝空清单" ($gitHelper -match '暂存路径清单为空')
Check "封装提供 Get-GitCurrentBranch" ($gitHelper -match 'function Get-GitCurrentBranch')
Check "封装提供 Sync-RemoteMain" ($gitHelper -match 'function Sync-RemoteMain')
Check "封装提供 Get-GitCommitsAhead" ($gitHelper -match 'function Get-GitCommitsAhead')

# ===== 10. 远端资产命名（R200 P0-1）=====
Write-Host ""
Write-Host "[10] 远端资产命名"

$assetsText = [IO.File]::ReadAllText($assetsPath, [Text.UTF8Encoding]::new($false))
$manifestText = [IO.File]::ReadAllText((Join-Path $root "scripts\update-manifest.ps1"), [Text.UTF8Encoding]::new($false))
Check "publish.ps1 dot-source publish-assets.ps1" ($text -match '\. \(Join-Path \$root "scripts\\publish-assets\.ps1"\)')
Check "update-manifest.ps1 dot-source publish-assets.ps1" ($manifestText -match 'Join-Path \$PSScriptRoot "publish-assets\.ps1"')
Check "publish-assets.ps1 提供 Get-RemoteNsisAssetName" ($assetsText -match 'function Get-RemoteNsisAssetName')
Check "publish.ps1 的远端资产名来自命名函数" `
  (($text -match '\$nsisAssetName = Get-RemoteNsisAssetName -Version \$version') -and `
   ($text -match '\$sigAssetName = Get-RemoteNsisSigAssetName -Version \$version'))
Check "publish.ps1 保留本地带空格构建名作为中间产物" ($text -match '\$localNsisName = "\$product" \+ "_')
Check "publish.ps1 按远端名生成上传用副本" (($text -match 'New-ReleaseAssetCopy') -and ($text -match 'Test-ReleaseAssetPair'))
Check "publish.ps1 不再用 productName 直接拼远端资产名" (-not ($text -match '\$nsisAssetName\s*=\s*"\$product"'))

Write-Host ""
if ($failed -eq 0) {
  Write-Host "== 结果：passed=$passed failed=$failed ==" -ForegroundColor Green
  exit 0
} else {
  Write-Host "== 结果：passed=$passed failed=$failed ==" -ForegroundColor Red
  exit 1
}
