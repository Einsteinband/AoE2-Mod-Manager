# scripts/tests/test-publish-git.ps1
# R191-2：发布 Git 操作封装的隔离测试。
#
# 全部在 %TEMP% 下的一次性 Git 仓库里进行（含一个本地 bare 仓库充当 origin），
# 不接触真实仓库、不联网、不推送任何真实远端。

$ErrorActionPreference = "Continue"   # git 的 warning 不应中断测试

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
. (Join-Path $root "scripts\publish-guard.ps1")
. (Join-Path $root "scripts\publish-git.ps1")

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

function New-TestRepo {
  param([string]$Name)
  $dir = Join-Path $env:TEMP ("r1912-" + $Name + "-" + [guid]::NewGuid().ToString('N').Substring(0, 6))
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  $null = & git -C $dir init -q -b main *> $null
  $null = & git -C $dir config user.email "test@example.invalid" *> $null
  $null = & git -C $dir config user.name "R1912 Test" *> $null
  $null = & git -C $dir config commit.gpgsign false *> $null
  $null = & git -C $dir config core.autocrlf false *> $null
  Set-Content -LiteralPath (Join-Path $dir ".gitignore") -Value ".DS_Store`n*.log" -Encoding UTF8
  Set-Content -LiteralPath (Join-Path $dir "README.md") -Value "# test" -Encoding UTF8
  $null = & git -C $dir add -- .gitignore README.md *> $null
  $null = & git -C $dir commit -q -m "init" *> $null
  return $dir
}

function Write-File {
  param([string]$Dir, [string]$Rel, [string]$Content)
  $full = Join-Path $Dir $Rel
  $parent = Split-Path -Parent $full
  if ($parent -and -not (Test-Path $parent)) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
  Set-Content -LiteralPath $full -Value $Content -Encoding UTF8
}

Write-Host "== R191-2 Git 操作封装隔离测试 =="

$repoA = New-TestRepo -Name "basic"
$bareA = Join-Path $env:TEMP ("r1912-origin-" + [guid]::NewGuid().ToString('N').Substring(0, 6) + ".git")
$null = & git init -q --bare $bareA *> $null
$null = & git -C $repoA remote add origin $bareA *> $null
$null = & git -C $repoA push -q origin HEAD:refs/heads/main *> $null

Write-Host ""
Write-Host "[1] 显式路径暂存"
Write-File $repoA "src/api.ts" "export const a = 1;"
Write-File $repoA "src/other.ts" "export const b = 2;"
Write-File $repoA "docs/note.md" "local note"

$status = Get-GitStatusLines -Root $repoA
$plan = Get-ReleaseFilePlan -StatusLines $status
Check "计划识别出 2 个可提交的 src 文件" ($plan.Include.Count -eq 2) "实际 $($plan.Include.Count)：$($plan.IncludePaths -join ',')"
Check "docs/note.md 被排除" ((@($plan.Exclude | Where-Object { $_.Path -eq "docs/note.md" })).Count -eq 1)

$null = Invoke-GitStagePaths -Root $repoA -Paths (Get-ReleaseFilePlan -StatusLines $status).IncludePaths
$staged = Get-StagedPaths -Root $repoA
Check "暂存区只包含 src 下两个文件" (($staged.Count -eq 2) -and ($staged -contains "src/api.ts") -and ($staged -notcontains "docs/note.md")) ("实际：" + ($staged -join ','))

$threw = $false
try { $null = Invoke-GitStagePaths -Root $repoA -Paths @() } catch { $threw = $true }
Check "空清单拒绝执行 git add" $threw

Write-Host ""
Write-Host "[2] 暂存区内容安全扫描"

Write-File $repoA "src/leak.ts" "const k = `"-----BEGIN RSA PRIVATE KEY-----`";"
$null = & git -C $repoA add -- src/leak.ts *> $null
$scan = Test-StagedContentSafety -Root $repoA
Check "识别出 PEM 私钥块" ((-not $scan.IsSafe) -and ($scan.Violations | ForEach-Object { $_.Path } ) -contains "src/leak.ts")
$null = & git -C $repoA reset -q -- src/leak.ts *> $null   # 测试内部清理，不属于被测试代码
Remove-Item -LiteralPath (Join-Path $repoA "src/leak.ts") -Force

Write-File $repoA "src/envdump.ts" "TAURI_SIGNING_PRIVATE_KEY=abcd1234"
$null = & git -C $repoA add -- src/envdump.ts *> $null
$scan = Test-StagedContentSafety -Root $repoA
Check "识别出签名私钥环境变量赋值" (-not $scan.IsSafe)
$null = & git -C $repoA reset -q -- src/envdump.ts *> $null
Remove-Item -LiteralPath (Join-Path $repoA "src/envdump.ts") -Force

$scan = Test-StagedContentSafety -Root $repoA
Check "正常源码扫描通过" $scan.IsSafe ("违规：" + (($scan.Violations | ForEach-Object { $_.Path }) -join ','))

Write-File $repoA "src/big.bin" ("x" * 2048)
$null = & git -C $repoA add -- src/big.bin *> $null
$scan = Test-StagedContentSafety -Root $repoA -MaxBytes 1024
Check "超大文件被拦截（阈值可配）" (-not $scan.IsSafe)
$null = & git -C $repoA reset -q -- src/big.bin *> $null
Remove-Item -LiteralPath (Join-Path $repoA "src/big.bin") -Force

Write-Host ""
Write-Host "[3] 提交"

$headBefore = Get-GitRefSha -Root $repoA -Ref "HEAD"
$headAfter = Invoke-GitCommit -Root $repoA -Message "chore: release v9.9.9"
Check "提交后 HEAD 前进" ($headAfter -ne $headBefore)
Check "提交信息正确" (((& git -C $repoA log -1 --pretty=%s) -join "") -eq "chore: release v9.9.9")

$threw = $false
try { $null = Invoke-GitCommit -Root $repoA -Message "empty commit" } catch { $threw = $true }
Check "无改动时提交失败（可捕获）" $threw

$status = Get-GitStatusLines -Root $repoA
$plan2 = Get-ReleaseFilePlan -StatusLines $status
Check "提交后只剩本地 docs 文件，无可提交项（幂等）" ($plan2.Include.Count -eq 0) "实际 $($plan2.IncludePaths -join ',')"

Write-Host ""
Write-Host "[4] 标签"

$tagSha = New-GitTagAt -Root $repoA -Tag "v9.9.9" -Sha $headAfter
Check "标签创建在该提交上" ($tagSha -eq $headAfter)
$planTag = Resolve-TagAction -Tag "v9.9.9" -HeadSha $headAfter -LocalTagSha (Get-GitRefSha -Root $repoA -Ref "refs/tags/v9.9.9")
Check "已有标签指向 HEAD → 可继续（push）" ($planTag.Action -eq 'push')

$planTag = Resolve-TagAction -Tag "v9.9.9" -HeadSha $headBefore -LocalTagSha $tagSha
Check "标签指向旧提交 → abort（版本已占用）" ($planTag.Action -eq 'abort')

Write-Host ""
Write-Host "[5] 推送与远端校验"

Push-GitRefs -Root $repoA -RefSpecs @("HEAD:refs/heads/main")
$remoteHead = (& git -C $bareA rev-parse refs/heads/main) -join ""
Check "分支推送成功（远端 main == 本地 HEAD）" ($remoteHead -eq $headAfter)

Push-GitRefs -Root $repoA -RefSpecs @("refs/tags/v9.9.9")
$remoteTag = Get-RemoteTagSha -Root $repoA -Tag "v9.9.9"
Check "标签推送成功且可被 ls-remote 读到" ($remoteTag -eq $headAfter)

$remoteTagMissing = Get-RemoteTagSha -Root $repoA -Tag "v0.0.0"
Check "不存在的远端标签返回 null" ($null -eq $remoteTagMissing)

Check "origin/main 是 HEAD 的祖先" (Test-GitIsAncestor -Root $repoA -Ancestor $headBefore -Descendant $headAfter)
Check "HEAD 不是 origin/main 旧提交的祖先（反向判断）" (-not (Test-GitIsAncestor -Root $repoA -Ancestor $headAfter -Descendant $headBefore))

Write-Host ""
Write-Host "[6] 推送失败可捕获（不联网，指向不存在的远端）"

$repoB = New-TestRepo -Name "pushfail"
$null = & git -C $repoB remote add origin (Join-Path $env:TEMP "r1912-no-such-remote.git") *> $null
$threw = $false
$errText = ""
try { Push-GitRefs -Root $repoB -RefSpecs @("HEAD:refs/heads/main") } catch { $threw = $true; $errText = $_.Exception.Message }
Check "推送失败抛异常" $threw
Check "异常信息包含推送上下文" ($errText -match '推送') $errText

Write-Host ""
Write-Host "[7] 推送后重跑幂等"

$status = Get-GitStatusLines -Root $repoA
$plan3 = Get-ReleaseFilePlan -StatusLines $status
Check "重跑时无可提交项" ($plan3.Include.Count -eq 0)
Check "重跑时本地与 origin/main 一致" ((Get-GitRefSha -Root $repoA -Ref "HEAD") -eq (Get-GitRefSha -Root $repoA -Ref "refs/remotes/origin/main"))
Check "重跑时远端标签已存在且一致 → 不再推送" ((Resolve-TagAction -Tag "v9.9.9" -HeadSha $headAfter -LocalTagSha $headAfter -RemoteTagSha $headAfter -RemoteChecked $true).Action -eq 'none')

# ===== 8. 当前分支读取（R194 P0-1）=====
Write-Host ""
Write-Host "[8] 当前分支读取"

$b = Get-GitCurrentBranch -Root $repoA
Check "main 分支识别正确" ($b.IsKnown -and (-not $b.IsDetached) -and ($b.Name -eq 'main')) "$($b.IsKnown)/$($b.IsDetached)/$($b.Name)"

$repoBr = New-TestRepo -Name "branch"
$headBr = Get-GitRefSha -Root $repoBr -Ref "HEAD"
$null = & git -C $repoBr checkout -q --detach $headBr *> $null
$b = Get-GitCurrentBranch -Root $repoBr
Check "detached HEAD → IsDetached=true" ($b.IsKnown -and $b.IsDetached) "$($b.IsKnown)/$($b.IsDetached)/$($b.Name)"
Check "detached 时名称不是 main" ($b.Name -ne 'main')
Check "detached 经 Resolve-BranchGuard 被拒" ((Resolve-BranchGuard -BranchName $b.Name -IsDetached $b.IsDetached -IsKnown $b.IsKnown).Action -eq 'abort')

$null = & git -C $repoBr checkout -q -b "feature/x" *> $null
$b = Get-GitCurrentBranch -Root $repoBr
Check "feature 分支识别正确" ($b.IsKnown -and (-not $b.IsDetached) -and ($b.Name -eq 'feature/x')) $b.Name
Check "feature 经 Resolve-BranchGuard 被拒" ((Resolve-BranchGuard -BranchName $b.Name -IsDetached $b.IsDetached -IsKnown $b.IsKnown).Action -eq 'abort')

# ===== 9. 刷新 origin/main（R194 P0-2）=====
Write-Host ""
Write-Host "[9] 刷新 origin/main"

$repoSyn = New-TestRepo -Name "sync"
$bareSyn = Join-Path $env:TEMP ("r194-origin-" + [guid]::NewGuid().ToString('N').Substring(0, 6) + ".git")
$null = & git init -q --bare $bareSyn *> $null
$null = & git -C $bareSyn symbolic-ref HEAD refs/heads/main *> $null
$null = & git -C $repoSyn remote add origin $bareSyn *> $null
$null = & git -C $repoSyn push -q origin HEAD:refs/heads/main *> $null
$stale = Get-GitRefSha -Root $repoSyn -Ref "refs/remotes/origin/main"

$clone = Join-Path $env:TEMP ("r194-clone-" + [guid]::NewGuid().ToString('N').Substring(0, 6))
$null = & git clone -q $bareSyn $clone *> $null
$null = & git -C $clone config user.email "test@example.invalid" *> $null
$null = & git -C $clone config user.name "R194 Test" *> $null
$null = & git -C $clone config core.autocrlf false *> $null
Write-File $clone "src/remote.ts" "export const r = 1;"
$null = & git -C $clone add -- src/remote.ts *> $null
$null = & git -C $clone commit -q -m "feat: 远端新增提交" *> $null
$null = & git -C $clone push -q origin HEAD:refs/heads/main *> $null
$remoteNew = Get-GitRefSha -Root $clone -Ref "HEAD"

Check "造出过期缓存（远端已前进）" (($stale -ne $remoteNew) -and (-not [string]::IsNullOrWhiteSpace($remoteNew)))
Check "刷新前 origin/main 仍是过期值" ((Get-GitRefSha -Root $repoSyn -Ref "refs/remotes/origin/main") -eq $stale)

$synced = Sync-RemoteMain -Root $repoSyn
Check "刷新成功：origin/main 指向远端最新提交" ($synced -eq $remoteNew)
Check "刷新未移动本地 HEAD" ((Get-GitRefSha -Root $repoSyn -Ref "HEAD") -ne $remoteNew)
Check "刷新未改变工作区" (((& git -C $repoSyn -c core.quotepath=false status --porcelain -uall | Measure-Object -Line).Lines) -eq 0)

$repoBad = New-TestRepo -Name "syncfail"
$null = & git -C $repoBad remote add origin (Join-Path $env:TEMP "r194-no-such-remote.git") *> $null
$threw = $false
$syncErr = ""
try { $null = Sync-RemoteMain -Root $repoBad } catch { $threw = $true; $syncErr = $_.Exception.Message }
Check "刷新失败抛异常" $threw
Check "失败提示明确不会退回旧状态" ($syncErr -match '不会退回使用过期的远端状态') $syncErr

$repoNoMain = New-TestRepo -Name "nomain"
$bareNoMain = Join-Path $env:TEMP ("r194-empty-" + [guid]::NewGuid().ToString('N').Substring(0, 6) + ".git")
$null = & git init -q --bare $bareNoMain *> $null
$null = & git -C $bareNoMain symbolic-ref HEAD refs/heads/main *> $null
$null = & git -C $repoNoMain remote add origin $bareNoMain *> $null
$threw = $false
try { $null = Sync-RemoteMain -Root $repoNoMain } catch { $threw = $true }
Check "远端没有 main 分支时刷新失败" $threw
Check "该场景下 origin/main 仍不可解析（不存在假成功）" ($null -eq (Get-GitRefSha -Root $repoNoMain -Ref "refs/remotes/origin/main"))

# ===== 10. 领先提交计数 =====
Write-Host ""
Write-Host "[10] 领先提交计数（DryRun 显示将推送多少个提交）"

Check "领先 1 个提交" ((Get-GitCommitsAhead -Root $repoSyn -Base $stale -Head $remoteNew) -eq 1)
Check "同一提交之间为 0" ((Get-GitCommitsAhead -Root $repoSyn -Base $remoteNew -Head $remoteNew) -eq 0)
Check "缺少 Base 返回 null" ($null -eq (Get-GitCommitsAhead -Root $repoSyn -Base "" -Head $remoteNew))
Check "缺少 Head 返回 null" ($null -eq (Get-GitCommitsAhead -Root $repoSyn -Base $stale -Head ""))

# 清理
foreach ($d in @($repoA, $repoB, $bareA, $repoBr, $repoSyn, $clone, $bareSyn, $repoBad, $repoNoMain, $bareNoMain)) {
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
