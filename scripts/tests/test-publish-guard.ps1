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
# 真实仓库与临时夹具用例需要只读的 git status 采集，与 publish.ps1 使用同一实现。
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

# 真实仓库当前状态：只校验「解析结果与 git status 行数一致」，不假设工作区一定干净或一定脏
$realLines = @(& git -C $root status --porcelain)
$realWs = Get-WorkspaceState -PorcelainLines $realLines
$realLineCount = @($realLines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }).Count
Check "真实仓库：状态解析结果与 git status 行数一致" ($realWs.Total -eq $realLineCount) "Total=$($realWs.Total) / lines=$realLineCount"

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
  @{ Line = "?? =ro";                               Expect = 'blocked'; Note = "根目录零字节未知文件：没有任何按名字放行的特例" },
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

# 发布专属文件必须能被识别为「可纳入」：用合成状态行断言，不依赖真实工作区此刻是否有未提交改动
$incProbe = Get-ReleaseFilePlan -StatusLines @(" M package.json", " M src-tauri/tauri.conf.json", " M RELEASE_NOTES.md")
Check "发布专属文件被识别为可纳入（>0）" ($incProbe.Include.Count -eq 3) "实际 $($incProbe.Include.Count)"

# 真实仓库：纳入清单必须与当前工作区状态一致（干净则全空，有改动则有条目），不得无脑全收也不得漏判
$realPlan = Get-ReleaseFilePlan -StatusLines $realLines
$realDirty = @($realLines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }).Count
Check "真实仓库：纳入清单与工作区状态一致" (((($realDirty -eq 0) -and ($realPlan.Total -eq 0)) -or (($realDirty -gt 0) -and ($realPlan.Total -gt 0)))) ("状态行=$realDirty 合计=$($realPlan.Total) 纳入=$($realPlan.Include.Count)")

# 真实仓库的未跟踪内容没有任何按名字放行的特例：凡是无法归类的，一律进入阻断清单。
$realExcludePaths = @($realPlan.Exclude | ForEach-Object { $_.Path })
$realUntrackedUnknown = @($realWs.Untracked | Where-Object { ($realPlan.IncludePaths -notcontains $_) -and ($realExcludePaths -notcontains $_) })
$realUntrackedNotBlocked = @($realUntrackedUnknown | Where-Object { $realPlan.BlockedPaths -notcontains $_ })
Check "真实仓库：未跟踪且无法归类的文件全部进入阻断清单" ($realUntrackedNotBlocked.Count -eq 0) ("漏拦：" + ($realUntrackedNotBlocked -join ",") + "；未跟踪合计：" + $realWs.Untracked.Count)
Check "真实仓库：不存在任何被豁免的未跟踪路径" ($realPlan.Blocked.Count -eq @($realPlan.Blocked | Where-Object { $realExcludePaths -notcontains $_.Path }).Count)
Check "真实仓库：未跟踪内容不会进入可纳入清单" (@($realPlan.IncludePaths | Where-Object { $realWs.Untracked -contains $_ }).Count -eq 0)

# ===== 4b. 未跟踪遗留场景（临时 Git 仓库夹具，不触碰主仓库）=====
Write-Host ""
Write-Host "[4b] 未跟踪遗留文件一律阻断（临时夹具）"

$fixtureRoot = Join-Path ([IO.Path]::GetTempPath()) ("aoe2mm-guard-leftover-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $fixtureRoot -Force | Out-Null
try {
  $null = & git -C $fixtureRoot init --quiet
  Set-Content -LiteralPath (Join-Path $fixtureRoot "tracked.txt") -Value "base" -NoNewline
  $null = & git -C $fixtureRoot add -- "tracked.txt"
  $null = & git -C $fixtureRoot -c user.name=test -c user.email=test@example.com commit --quiet -m "base"

  # 与历史遗留同形的文件：根目录、零字节、普通文件、未跟踪
  $null = New-Item -ItemType File -Path (Join-Path $fixtureRoot "=ro")
  $null = New-Item -ItemType File -Path (Join-Path $fixtureRoot "unknown.bin")

  $fLines = Get-GitStatusLines -Root $fixtureRoot
  $fWs = Get-WorkspaceState -PorcelainLines $fLines
  $fPlan = Get-ReleaseFilePlan -StatusLines $fLines
  Check "夹具：零字节未跟踪文件被识别为未跟踪" ($fWs.Untracked -contains "=ro") ($fWs.Untracked -join ",")
  Check "夹具：零字节未跟踪文件不再被豁免，进入阻断清单" ($fPlan.BlockedPaths -contains "=ro") ($fPlan.BlockedPaths -join ",")
  Check "夹具：同批未知未跟踪文件一并阻断" ($fPlan.BlockedPaths -contains "unknown.bin")
  Check "夹具：工作区不可发布" (-not $fPlan.CanPublish)
  Check "夹具：阻断项不进入可纳入清单" (-not ($fPlan.IncludePaths -contains "=ro"))
  Check "夹具：阻断项不进入发布专属白名单" (-not ((Resolve-ReleaseCommitPolicy -Entries $fPlan.Include).AllowedPaths -contains "=ro"))

  # 文件大小与类型不再影响判定：非零字节同名文件、未跟踪目录内的文件同样阻断
  Set-Content -LiteralPath (Join-Path $fixtureRoot "=ro") -Value "x" -NoNewline
  New-Item -ItemType Directory -Path (Join-Path $fixtureRoot "leftover-dir") -Force | Out-Null
  Set-Content -LiteralPath (Join-Path $fixtureRoot "leftover-dir\a.bin") -Value "y" -NoNewline
  $fPlan2 = Get-ReleaseFilePlan -StatusLines (Get-GitStatusLines -Root $fixtureRoot)
  Check "夹具：非零字节的同名文件仍阻断" ($fPlan2.BlockedPaths -contains "=ro")
  Check "夹具：未跟踪目录内的文件逐个列为阻断" ($fPlan2.BlockedPaths -contains "leftover-dir/a.bin") ($fPlan2.BlockedPaths -join ",")

  # 已暂存的非白名单文件：暂存区非空 → 预检必须中止
  $null = & git -C $fixtureRoot add -- "unknown.bin"
  $fWs3 = Get-WorkspaceState -PorcelainLines (Get-GitStatusLines -Root $fixtureRoot)
  Check "夹具：已暂存的非白名单文件被判为 HasStaged" ($fWs3.HasStaged -and ($fWs3.Staged -contains "unknown.bin")) ($fWs3.Staged -join ",")

  # 干净工作区：允许通过
  $cleanRoot = Join-Path ([IO.Path]::GetTempPath()) ("aoe2mm-guard-clean-" + [guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Path $cleanRoot -Force | Out-Null
  try {
    $null = & git -C $cleanRoot init --quiet
    Set-Content -LiteralPath (Join-Path $cleanRoot "tracked.txt") -Value "base" -NoNewline
    $null = & git -C $cleanRoot add -- "tracked.txt"
    $null = & git -C $cleanRoot -c user.name=test -c user.email=test@example.com commit --quiet -m "base"
    $cLines = Get-GitStatusLines -Root $cleanRoot
    $cWs = Get-WorkspaceState -PorcelainLines $cLines
    $cPlan = Get-ReleaseFilePlan -StatusLines $cLines
    Check "夹具：干净工作区判为干净" ($cWs.IsClean -and $cWs.Total -eq 0) ("Total=" + $cWs.Total)
    Check "夹具：干净工作区允许通过门禁" ($cPlan.CanPublish -and $cPlan.Total -eq 0)
  } finally {
    Remove-Item -LiteralPath $cleanRoot -Recurse -Force -ErrorAction SilentlyContinue
  }
} finally {
  Remove-Item -LiteralPath $fixtureRoot -Recurse -Force -ErrorAction SilentlyContinue
}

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

$p = Resolve-ReleaseCommitPolicy -Entries @("mystery.bin")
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
