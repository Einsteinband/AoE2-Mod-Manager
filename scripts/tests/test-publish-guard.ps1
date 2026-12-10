# scripts/tests/test-publish-guard.ps1
# R191-1：发布守卫纯函数定向测试（不触碰真实仓库、不联网、不构建）。
#
# 覆盖：
#   - 工作区状态解析：干净 / 仅未暂存 / 仅已暂存 / 仅未跟踪 / 两类同时存在 / 忽略项
#   - 标签决策：需新建 / 需推送 / 远端已一致 / 本地或远端指向不一致 / 远端有本地无 / HEAD 异常
#   - Release 决策：无 Release / Draft 缺资产 / Draft 齐全 / 已正式发布 / 状态未知 /
#                   上传部分失败后重跑的补传判断

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$guardPath = Join-Path $root "scripts\publish-guard.ps1"
$gitHelperPath = Join-Path $root "scripts\publish-git.ps1"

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

Write-Host "== R191-1 发布守卫定向测试 =="

if (-not (Test-Path -LiteralPath $guardPath -PathType Leaf)) {
  Write-Host "找不到 scripts\publish-guard.ps1，测试中止。" -ForegroundColor Red
  exit 2
}
. $guardPath

if (-not (Test-Path -LiteralPath $gitHelperPath -PathType Leaf)) {
  Write-Host "找不到 scripts\publish-git.ps1，测试中止。" -ForegroundColor Red
  exit 2
}
# 真实仓库用例需要只读的「遗留文件事实采集」，与 publish.ps1 使用同一实现。
. $gitHelperPath

$bytes = [IO.File]::ReadAllBytes($guardPath)
Check "publish-guard.ps1 为 UTF-8 带 BOM" ($bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF)

# ===== 1. 工作区状态 =====
Write-Host ""
Write-Host "[1] 工作区状态解析"

$ws = Get-WorkspaceState -PorcelainLines @()
Check "空输出判为干净" ($ws.IsClean -and $ws.Total -eq 0)

$ws = Get-WorkspaceState -PorcelainLines @("?? notes.txt")
Check "仅未跟踪 → 不干净且无暂存/未暂存" ((-not $ws.IsClean) -and $ws.HasUntracked -and (-not $ws.HasStaged) -and (-not $ws.HasUnstaged))

$ws = Get-WorkspaceState -PorcelainLines @(" M src/api.ts")
Check "仅未暂存修改 → HasUnstaged" ((-not $ws.IsClean) -and $ws.HasUnstaged -and (-not $ws.HasStaged))
Check "未暂存路径解析正确" ($ws.Unstaged -contains "src/api.ts")

$ws = Get-WorkspaceState -PorcelainLines @("M  src/api.ts")
Check "仅已暂存 → HasStaged" ((-not $ws.IsClean) -and $ws.HasStaged -and (-not $ws.HasUnstaged))

$ws = Get-WorkspaceState -PorcelainLines @("MM src/api.ts")
Check "同一文件既暂存又修改 → 两个标记都为真" ($ws.HasStaged -and $ws.HasUnstaged -and $ws.Total -eq 2)

$ws = Get-WorkspaceState -PorcelainLines @(" M a.ts", "M  b.ts", "?? c.ps1", "A  d.md")
Check "混合状态：Total 计到 4 项" ($ws.Total -eq 4) ("实际 Total=$($ws.Total)")
Check "混合状态：已暂存 2 项（b、d）" ($ws.Staged.Count -eq 2) ("实际 $($ws.Staged -join ',')")
Check "混合状态：未暂存 1 项（a）" ($ws.Unstaged.Count -eq 1)
Check "混合状态：未跟踪 1 项（c）" ($ws.Untracked.Count -eq 1)

$ws = Get-WorkspaceState -PorcelainLines @("!! build/", "D  old.txt")
Check "忽略项不计入，删除项计入暂存" ((-not $ws.IsClean) -and $ws.HasStaged -and ($ws.Total -eq 1))

# 真实仓库当前状态：必须被判为不干净（用于确认守卫在真实脏工作区上真的会拦）
$realLines = @(& git -C $root status --porcelain)
$realWs = Get-WorkspaceState -PorcelainLines $realLines
Check "真实仓库当前被判为脏工作区（禁止发布）" (-not $realWs.IsClean) "Total=$($realWs.Total)"

# ===== 2. 标签决策 =====
Write-Host ""
Write-Host "[2] 标签决策"

$head = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
$other = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"

$r = Resolve-TagAction -Tag "v1.0.0" -HeadSha $head
Check "本地无标签 → create" ($r.Action -eq 'create')

$r = Resolve-TagAction -Tag "v1.0.0" -HeadSha $head -LocalTagSha $head
Check "本地有且指向 HEAD（远端未查）→ push" ($r.Action -eq 'push')

$r = Resolve-TagAction -Tag "v1.0.0" -HeadSha $head -LocalTagSha $head -RemoteTagSha $head -RemoteChecked $true
Check "本地与远端都指向 HEAD → none（不重复推送）" ($r.Action -eq 'none')

$r = Resolve-TagAction -Tag "v1.0.0" -HeadSha $head -LocalTagSha $head -RemoteChecked $true
Check "本地有、远端无 → push" ($r.Action -eq 'push')

$r = Resolve-TagAction -Tag "v1.0.0" -HeadSha $head -LocalTagSha $other
Check "本地标签指向别的提交 → abort" ($r.Action -eq 'abort') $r.Reason

$r = Resolve-TagAction -Tag "v1.0.0" -HeadSha $head -LocalTagSha $head -RemoteTagSha $other -RemoteChecked $true
Check "远端标签指向别的提交 → abort" ($r.Action -eq 'abort') $r.Reason

$r = Resolve-TagAction -Tag "v1.0.0" -HeadSha $head -RemoteTagSha $head -RemoteChecked $true
Check "远端有标签但本地没有 → abort（要求先 fetch）" ($r.Action -eq 'abort') $r.Reason

$r = Resolve-TagAction -Tag "v1.0.0" -HeadSha ""
Check "HEAD 无法解析 → abort" ($r.Action -eq 'abort')

# ===== 3. Release 决策 =====
Write-Host ""
Write-Host "[3] Release / Draft 决策"

$expected = @("app.exe", "app.exe.sig", "latest.json", "portable.zip")

$r = Resolve-ReleasePlan -Tag "v1.0.0" -RemoteState "absent" -ExpectedAssets $expected -RemoteAssets @()
Check "远端无 Release → create_draft 且要传 4 个" (($r.Action -eq 'create_draft') -and $r.Missing.Count -eq 4)

$r = Resolve-ReleasePlan -Tag "v1.0.0" -RemoteState "draft" -ExpectedAssets $expected -RemoteAssets @()
Check "Draft 无资产 → upload_missing 4 个" (($r.Action -eq 'upload_missing') -and $r.Missing.Count -eq 4)

$r = Resolve-ReleasePlan -Tag "v1.0.0" -RemoteState "draft" -ExpectedAssets $expected -RemoteAssets @("app.exe", "app.exe.sig")
Check "Draft 只传了 2 个 → 只补 2 个" (($r.Action -eq 'upload_missing') -and $r.Missing.Count -eq 2)
Check "补传名单正是缺失的两个" (($r.Missing -contains "latest.json") -and ($r.Missing -contains "portable.zip") -and ($r.Missing -notcontains "app.exe"))

$r = Resolve-ReleasePlan -Tag "v1.0.0" -RemoteState "draft" -ExpectedAssets $expected -RemoteAssets $expected
Check "Draft 资产齐全 → complete（跳过上传）" (($r.Action -eq 'complete') -and $r.Missing.Count -eq 0)

$r = Resolve-ReleasePlan -Tag "v1.0.0" -RemoteState "draft" -ExpectedAssets $expected -RemoteAssets @("app.exe", "app.exe.sig", "latest.json", "portable.zip", "extra.txt")
Check "Draft 有额外资产且必需的齐全 → complete" ($r.Action -eq 'complete')

$r = Resolve-ReleasePlan -Tag "v1.0.0" -RemoteState "published" -ExpectedAssets $expected -RemoteAssets $expected
Check "已正式发布 → abort（绝不覆盖）" ($r.Action -eq 'abort') $r.Reason

$r = Resolve-ReleasePlan -Tag "v1.0.0" -RemoteState "unknown" -ExpectedAssets $expected -RemoteAssets @()
Check "状态未知 → abort" ($r.Action -eq 'abort') $r.Reason

# 上传失败后重跑：上次成功 3 个、第 4 个失败
$afterFail = @("app.exe", "app.exe.sig")
$r = Resolve-ReleasePlan -Tag "v1.0.0" -RemoteState "draft" -ExpectedAssets $expected -RemoteAssets $afterFail
Check "上传中断后重跑：只补剩余 2 个，不重复传已成功项" (($r.Action -eq 'upload_missing') -and ($r.Missing.Count -eq 2) -and ($r.Present.Count -eq 2))

# ===== 4. 自动纳入 / 排除 / 阻断规则 =====
Write-Host ""
Write-Host "[4] 文件归类（R191-2 自动纳入规则）"

$cases = @(
  @{ Line = " M src/api.ts";                        Expect = 'include'; Note = "已跟踪源码修改" },
  @{ Line = "?? src-tauri/src/update_flow.rs";      Expect = 'include'; Note = "新增 Rust 源码" },
  @{ Line = "?? src/components/UpdateNoticePanel.vue"; Expect = 'include'; Note = "新增 Vue 组件" },
  @{ Line = "?? src/update/";                       Expect = 'include'; Note = "新增整个目录" },
  @{ Line = "?? scripts/publish-guard.ps1";         Expect = 'include'; Note = "新增发布工具脚本" },
  @{ Line = " M .gitignore";                        Expect = 'include'; Note = "根配置" },
  @{ Line = " M package.json";                      Expect = 'include'; Note = "依赖与脚本清单" },
  @{ Line = " D src/old.ts";                        Expect = 'include'; Note = "删除源码" },
  @{ Line = "R  src/a.ts -> src/b.ts";              Expect = 'include'; Note = "重命名取新路径" },
  @{ Line = "?? docs/handoff/CONTRACTS.md";         Expect = 'exclude'; Note = "交接文档" },
  @{ Line = " M AGENTS.md";                         Expect = 'exclude'; Note = "AI 协作规则" },
  @{ Line = "?? publish.ps1";                       Expect = 'exclude'; Note = "本地发布脚本" },
  @{ Line = "?? latest.json";                       Expect = 'exclude'; Note = "更新清单产物" },
  @{ Line = "?? dist-portable/x.zip";               Expect = 'exclude'; Note = "便携包产物" },
  @{ Line = "?? src-tauri/target/release/a.exe";    Expect = 'exclude'; Note = "构建产物" },
  @{ Line = "?? src/debug.log";                     Expect = 'exclude'; Note = "日志" },
  @{ Line = "?? =ro";                               Expect = 'blocked'; Note = "已知遗留路径在路径规划层仍为阻断（豁免只发生在专门校验层）" },
  @{ Line = "?? unknown.bin";                       Expect = 'blocked'; Note = "根目录其他未知文件" },
  @{ Line = "?? src-tauri/keys/aoe2mm.key";         Expect = 'blocked'; Note = "私钥文件" },
  @{ Line = "?? .env.local";                        Expect = 'blocked'; Note = "环境变量文件" },
  @{ Line = "?? src/credentials.json";              Expect = 'blocked'; Note = "凭据文件" },
  @{ Line = "?? config/id_rsa";                     Expect = 'blocked'; Note = "SSH 私钥" },
  @{ Line = "?? src-tauri/certs/app.pfx";           Expect = 'blocked'; Note = "证书私钥容器" }
)

foreach ($c in $cases) {
  $p = Get-ReleaseFilePlan -StatusLines @($c.Line)
  $actual = if ($p.Include.Count -eq 1) { 'include' } elseif ($p.Exclude.Count -eq 1) { 'exclude' } elseif ($p.Blocked.Count -eq 1) { 'blocked' } else { 'none' }
  Check ("$($c.Note)：$($c.Line.Trim()) → $($c.Expect)") ($actual -eq $c.Expect) "实际 $actual"
}

$mixed = @(" M src/api.ts", "?? src/update/", "?? docs/ddd/CURRENT_STATUS.md", "?? =ro", "?? src-tauri/keys/a.key")
$p = Get-ReleaseFilePlan -StatusLines $mixed
Check "混合场景：纳入 2 个" ($p.Include.Count -eq 2) "实际 $($p.Include.Count)"
Check "混合场景：排除 1 个" ($p.Exclude.Count -eq 1)
Check "混合场景：阻断 2 个" ($p.Blocked.Count -eq 2)
Check "混合场景：CanPublish=false" (-not $p.CanPublish)
Check "混合场景：IncludePaths 只含纳入项" (($p.IncludePaths -contains "src/api.ts") -and ($p.IncludePaths -contains "src/update/") -and ($p.IncludePaths -notcontains "docs/ddd/CURRENT_STATUS.md"))

$p = Get-ReleaseFilePlan -StatusLines @(" M src/api.ts", "?? scripts/tests/x.ps1")
Check "全部可纳入：CanPublish=true" ($p.CanPublish -and $p.Include.Count -eq 2)

$p = Get-ReleaseFilePlan -StatusLines @()
Check "空工作区：三份清单都为空" (($p.Total -eq 0) -and $p.CanPublish)

# 真实仓库：应能识别出「可纳入 + 阻断」而不是无脑全收
$realPlan = Get-ReleaseFilePlan -StatusLines $realLines
Check "真实仓库：识别出待纳入的文件（>0）" ($realPlan.Include.Count -gt 0) "实际 $($realPlan.Include.Count)"

# 真实仓库的已知遗留文件：必须被识别为「零字节、未跟踪的普通文件」并由专门层豁免；
# 文件不存在时（例如已被清理）不得凭空造出豁免，也不得出现阻断。
$realFacts = Get-KnownLeftoverFacts -Root $root -Paths (Get-KnownLeftoverPaths) -StagedPaths $realWs.Staged
$realLeftover = Resolve-KnownLeftoverPlan -Facts $realFacts
$realBlockedAfterExempt = @($realPlan.Blocked | Where-Object { $realLeftover.ExemptPaths -notcontains ([string]$_.Path).Replace('\', '/').Trim() })
$roPresent = Test-Path -LiteralPath (Join-Path $root "=ro")

if ($roPresent) {
  Check "真实仓库：\`=ro 被识别为已知零字节遗留文件" (($realLeftover.ExemptPaths -contains "=ro") -and ($realLeftover.Violations.Count -eq 0)) (($realLeftover.Violations | ForEach-Object { $_.Path + ":" + $_.Reason }) -join "; ")
  Check "真实仓库：\`=ro 被明确豁免，不再出现在阻断清单" (-not (@($realBlockedAfterExempt | ForEach-Object { $_.Path }) -contains "=ro")) ((@($realBlockedAfterExempt | ForEach-Object { $_.Path })) -join ",")
} else {
  Check "真实仓库：\`=ro 不存在时不产生豁免" (($realLeftover.ExemptPaths.Count -eq 0) -and ($realLeftover.Violations.Count -eq 0))
}

Check "真实仓库：\`=ro 不进入可纳入清单" (-not ($realPlan.IncludePaths -contains "=ro"))
Check "真实仓库：\`=ro 不进入发布专属白名单" (-not ((Resolve-ReleaseCommitPolicy -Entries $realPlan.Include).AllowedPaths -contains "=ro"))

# ===== 4b. 已知遗留文件精确豁免（属性校验）=====
Write-Host ""
Write-Host "[4b] 已知遗留文件精确豁免"

function New-LeftoverFact {
  param(
    [string]$Path = "=ro",
    [string]$Kind = "file",
    [int64]$Length = 0,
    [bool]$Staged = $false,
    [bool]$Tracked = $false
  )
  return [pscustomobject]@{ Path = $Path; Kind = $Kind; Length = $Length; Staged = $Staged; Tracked = $Tracked }
}

$l = Resolve-KnownLeftoverPlan -Facts @(New-LeftoverFact)
Check "根目录零字节普通未跟踪文件 → 豁免" (($l.ExemptPaths -contains "=ro") -and ($l.Violations.Count -eq 0)) ($l.ViolationPaths -join ",")

$l = Resolve-KnownLeftoverPlan -Facts @(New-LeftoverFact -Length 12)
Check "非零字节 → 阻断" (($l.ViolationPaths -contains "=ro") -and ($l.ExemptPaths.Count -eq 0)) ((@($l.Violations | ForEach-Object { $_.Reason })) -join "; ")

$l = Resolve-KnownLeftoverPlan -Facts @(New-LeftoverFact -Kind "directory")
Check "是目录 → 阻断" (($l.ViolationPaths -contains "=ro") -and ($l.ExemptPaths.Count -eq 0)) ((@($l.Violations | ForEach-Object { $_.Reason })) -join "; ")

$l = Resolve-KnownLeftoverPlan -Facts @(New-LeftoverFact -Kind "link")
Check "是符号链接 / 重解析点 → 阻断" (($l.ViolationPaths -contains "=ro") -and ($l.ExemptPaths.Count -eq 0)) ((@($l.Violations | ForEach-Object { $_.Reason })) -join "; ")

$l = Resolve-KnownLeftoverPlan -Facts @(New-LeftoverFact -Staged $true)
Check "已进入暂存区 → 阻断" (($l.ViolationPaths -contains "=ro") -and ($l.ExemptPaths.Count -eq 0)) ((@($l.Violations | ForEach-Object { $_.Reason })) -join "; ")

$l = Resolve-KnownLeftoverPlan -Facts @(New-LeftoverFact -Tracked $true)
Check "已被 Git 跟踪 → 阻断" (($l.ViolationPaths -contains "=ro") -and ($l.ExemptPaths.Count -eq 0)) ((@($l.Violations | ForEach-Object { $_.Reason })) -join "; ")

$l = Resolve-KnownLeftoverPlan -Facts @(New-LeftoverFact -Kind "missing")
Check "不存在 → 既不豁免也不阻断" (($l.Absent -contains "=ro") -and ($l.Exempt.Count -eq 0) -and ($l.Violations.Count -eq 0))

$l = Resolve-KnownLeftoverPlan -Facts @()
Check "缺少事实 → 阻断（不默认放行）" ($l.ViolationPaths -contains "=ro") ((@($l.Violations | ForEach-Object { $_.Reason })) -join "; ")

$l = Resolve-KnownLeftoverPlan -Facts @(New-LeftoverFact -Path "=ro2")
Check "白名单之外的路径不被豁免（精确匹配）" (-not ($l.ExemptPaths -contains "=ro2"))

# 豁免不影响路径规划层：未知文件仍阻断，=ro 仍留在 Blocked 由专门层扣除
$p = Get-ReleaseFilePlan -StatusLines @("?? =ro", "?? unknown.bin", " M src/api.ts")
Check "=ro 之外的未知文件仍被阻断" ($p.BlockedPaths -contains "unknown.bin")
Check "路径规划结果不被豁免改变：=ro 仍在 Blocked" ($p.BlockedPaths -contains "=ro")
$restBlocked = @($p.Blocked | Where-Object { (Resolve-KnownLeftoverPlan -Facts @(New-LeftoverFact)).ExemptPaths -notcontains $_.Path })
Check "扣除豁免后仍保留真正阻断项" (($restBlocked.Count -eq 1) -and ($restBlocked[0].Path -eq "unknown.bin")) ((@($restBlocked | ForEach-Object { $_.Path })) -join ",")

# 残留计算：豁免只作用于未跟踪一类
$ws = Get-WorkspaceState -PorcelainLines @("?? =ro")
$res = Get-WorkspaceResidual -State $ws -ExemptPaths @("=ro")
Check "残留：仅 =ro 时视为干净" ($res.IsClean) "Total=$($res.Total)"
Check "残留：=ro 记入 Exempted" ($res.Exempted -contains "=ro")

$ws = Get-WorkspaceState -PorcelainLines @("?? =ro", " M src/api.ts")
$res = Get-WorkspaceResidual -State $ws -ExemptPaths @("=ro")
Check "残留：其他未暂存修改仍计入" ((-not $res.IsClean) -and ($res.Unstaged -contains "src/api.ts"))

$ws = Get-WorkspaceState -PorcelainLines @("A  =ro")
$res = Get-WorkspaceResidual -State $ws -ExemptPaths @("=ro")
Check "残留：=ro 若被暂存仍计入残留" ((-not $res.IsClean) -and ($res.Staged -contains "=ro"))

$ws = Get-WorkspaceState -PorcelainLines @("?? other.bin")
$res = Get-WorkspaceResidual -State $ws -ExemptPaths @("=ro")
Check "残留：未豁免的未跟踪文件仍计入" ((-not $res.IsClean) -and ($res.Untracked -contains "other.bin"))

# ===== 5. 分支推送决策 =====
Write-Host ""
Write-Host "[5] 分支推送决策"

$r = Resolve-BranchPushAction -LocalHead $head -RemoteHead $head
Check "本地与远端一致 → none" ($r.Action -eq 'none')

$r = Resolve-BranchPushAction -LocalHead $head -RemoteHead $other -RemoteIsAncestor $true
Check "远端是本地祖先 → push（可快进）" ($r.Action -eq 'push')

$r = Resolve-BranchPushAction -LocalHead $head -RemoteHead $other -LocalIsAncestor $true
Check "本地落后 → abort" ($r.Action -eq 'abort') $r.Reason

$r = Resolve-BranchPushAction -LocalHead $head -RemoteHead $other
Check "分叉 → abort（不自动合并、不强推）" ($r.Action -eq 'abort') $r.Reason

$r = Resolve-BranchPushAction -LocalHead $head -RemoteHead ""
Check "缺 origin/main → abort" ($r.Action -eq 'abort')

$r = Resolve-BranchPushAction -LocalHead "" -RemoteHead $head
Check "缺本地 HEAD → abort" ($r.Action -eq 'abort')

# ===== 6. 分支保护（R194 P0-1）=====
Write-Host ""
Write-Host "[6] 分支保护"

$r = Resolve-BranchGuard -BranchName "main"
Check "main → allow" ($r.Action -eq 'allow') $r.Reason

$r = Resolve-BranchGuard -BranchName "feature/update-ui"
Check "feature 分支 → abort 且提示分支名" (($r.Action -eq 'abort') -and ($r.Reason -match 'feature/update-ui')) $r.Reason

$r = Resolve-BranchGuard -BranchName "release"
Check "其他分支 → abort" ($r.Action -eq 'abort') $r.Reason

$r = Resolve-BranchGuard -BranchName "HEAD" -IsDetached $true
Check "detached HEAD（名为 HEAD）→ abort" (($r.Action -eq 'abort') -and ($r.Reason -match 'detached')) $r.Reason

$r = Resolve-BranchGuard -BranchName "" -IsKnown $false
Check "无法获取分支 → abort" (($r.Action -eq 'abort') -and ($r.Reason -match '无法获取')) $r.Reason

$r = Resolve-BranchGuard -BranchName ""
Check "空分支名 → abort" ($r.Action -eq 'abort')

$r = Resolve-BranchGuard -BranchName "main" -IsKnown $false
Check "IsKnown=false 时即使名为 main 也 abort" ($r.Action -eq 'abort')

$r = Resolve-BranchGuard -BranchName "develop" -RequiredBranch "develop"
Check "RequiredBranch 可配置（非 main 场景）" ($r.Action -eq 'allow')

# ===== 7. Release Commit 范围门禁（R194 P0-3）=====
Write-Host ""
Write-Host "[7] Release Commit 范围门禁"

$verFiles = @(" M package.json", " M src-tauri/Cargo.toml", " M src-tauri/tauri.conf.json")

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines $verFiles).Include
Check "仅三处版本文件 → commit（3 个）" (($p.Action -eq 'commit') -and ($p.Allowed.Count -eq 3)) "$($p.Action) / $($p.Allowed.Count)"
Check "仅三处版本文件 → 无违规" ($p.Violations.Count -eq 0)

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines ($verFiles + " M RELEASE_NOTES.md")).Include
Check "版本文件 + RELEASE_NOTES → commit（4 个）" (($p.Action -eq 'commit') -and ($p.Allowed.Count -eq 4)) "$($p.Action) / $($p.Allowed.Count)"

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines @(" M RELEASE_NOTES.md")).Include
Check "只有 RELEASE_NOTES → commit（1 个）" (($p.Action -eq 'commit') -and ($p.Allowed.Count -eq 1)) $p.Action

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines @(" M package.json", " M src/api.ts")).Include
Check "版本文件 + 业务源码 → abort，且列出 src/api.ts" (($p.Action -eq 'abort') -and ($p.ViolationPaths -contains "src/api.ts")) "$($p.Action) / $($p.ViolationPaths -join ',')"

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines @(" M package.json", "?? src/components/__tests__/new.spec.ts")).Include
Check "版本文件 + 新增测试文件 → abort" (($p.Action -eq 'abort') -and ($p.ViolationPaths -contains "src/components/__tests__/new.spec.ts")) "$($p.Action) / $($p.ViolationPaths -join ',')"

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines @(" M package.json", " M scripts/update-manifest.ps1")).Include
Check "版本文件 + 发布脚本 → abort" (($p.Action -eq 'abort') -and ($p.ViolationPaths -contains "scripts/update-manifest.ps1")) "$($p.Action)"

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines @("?? src-tauri/src/update_flow.rs")).Include
Check "只有业务源码 → abort" ($p.Action -eq 'abort') $p.Action

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines @(" D src/old.ts")).Include
Check "删除业务源码 → abort" (($p.Action -eq 'abort') -and ($p.ViolationPaths -contains "src/old.ts")) "$($p.Action)"

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines @("R  old-app.json -> src-tauri/tauri.conf.json")).Include
Check "重命名到发布专属路径 → 按新路径允许" (($p.Action -eq 'commit') -and ($p.Allowed -contains "src-tauri/tauri.conf.json")) "$($p.Action) / $($p.Allowed -join ',')"

$p = Resolve-ReleaseCommitPolicy -Entries @("package.json.bak")
Check "重命名离开发布专属路径（目标名）→ abort" ($p.Action -eq 'abort') "$($p.Action)"

$p = Resolve-ReleaseCommitPolicy -Entries @("=ro")
Check "未知路径（字符串直接传入）→ abort" ($p.Action -eq 'abort') $p.Action

$p = Resolve-ReleaseCommitPolicy -Entries @(" M package.json", " docs/x.md")
Check "路径带前导空格 / 文档 → abort" (($p.Action -eq 'abort') -and ($p.ViolationPaths -contains "docs/x.md")) "$($p.ViolationPaths -join ',')"

$p = Resolve-ReleaseCommitPolicy -Entries @()
Check "无待提交项 → reuse（不创建 Release Commit）" (($p.Action -eq 'reuse') -and $p.Allowed.Count -eq 0) $p.Action

$p = Resolve-ReleaseCommitPolicy -Entries (Get-ReleaseFilePlan -StatusLines $verFiles).Include -AllowedPaths @("package.json")
Check "AllowedPaths 可覆盖（只剩 package.json 时 tauri.conf.json 转为违规）" (($p.Action -eq 'abort') -and ($p.ViolationPaths -contains "src-tauri/tauri.conf.json")) "$($p.Action)"

Check "发布专属白名单固定 4 项" ((Get-ReleaseCommitAllowedPaths).Count -eq 4) ((Get-ReleaseCommitAllowedPaths) -join ',')

Write-Host ""
if ($failed -eq 0) {
  Write-Host "== 结果：passed=$passed failed=$failed ==" -ForegroundColor Green
  exit 0
} else {
  Write-Host "== 结果：passed=$passed failed=$failed ==" -ForegroundColor Red
  exit 1
}
