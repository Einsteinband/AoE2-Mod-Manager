# scripts/publish-guard.ps1
# R191-1：发布流程的纯函数守卫（无副作用，供 publish.ps1 调用，供测试直接单测）。
#
# 设计原则：
#   - 只做判断，不执行 git / gh / npm，不读写文件，不访问网络；
#   - 输入是已经采集好的事实（porcelain 行、SHA、资产名），输出是「下一步动作 + 原因」；
#   - 便于在临时目录用合成数据覆盖各种脏工作区 / tag / Draft 场景。
#
# 约定：
#   Action 取值
#     Tag：      create（本地无标签，需新建）| push（本地有，需推远端）| none（远端已有且一致）| abort
#     Release：  create_draft（远端无 Release）| upload_missing（Draft 存在，补传缺失）| complete（Draft 齐全，直接发布）| abort

function Get-WorkspaceState {
  <#
    .SYNOPSIS
      解析 `git status --porcelain` 输出，区分已暂存 / 未暂存 / 未跟踪。
    .DESCRIPTION
      porcelain v1 每行形如 "XY path"：X = 暂存区状态，Y = 工作区状态。
      "??" = 未跟踪；"!!" = 被忽略（默认不出现）。
      任何一类存在即视为工作区不干净 —— 发布前必须全部为空。
  #>
  param([string[]]$PorcelainLines = @())

  $staged = New-Object System.Collections.ArrayList
  $unstaged = New-Object System.Collections.ArrayList
  $untracked = New-Object System.Collections.ArrayList

  foreach ($line in $PorcelainLines) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    if ($line.Length -lt 3) { continue }

    $x = $line.Substring(0, 1)
    $y = $line.Substring(1, 1)
    $path = $line.Substring(3).Trim()

    if ($x -eq '?' -and $y -eq '?') { [void]$untracked.Add($path); continue }
    if ($x -eq '!' -and $y -eq '!') { continue }

    if ($x -ne ' ' -and $x -ne '?') { [void]$staged.Add($path) }
    if ($y -ne ' ' -and $y -ne '?') { [void]$unstaged.Add($path) }
  }

  $total = $staged.Count + $unstaged.Count + $untracked.Count

  return [pscustomobject]@{
    IsClean      = ($total -eq 0)
    HasStaged    = ($staged.Count -gt 0)
    HasUnstaged  = ($unstaged.Count -gt 0)
    HasUntracked = ($untracked.Count -gt 0)
    Staged       = @($staged.ToArray())
    Unstaged     = @($unstaged.ToArray())
    Untracked    = @($untracked.ToArray())
    Total        = $total
  }
}

function Resolve-TagAction {
  <#
    .SYNOPSIS
      判断发布标签该新建、该推送、还是该中止。
    .DESCRIPTION
      必须满足「标签指向当前 HEAD」这一条，否则拒绝继续：
        - 本地有标签且指向别的提交 → abort（版本已占用）
        - 远端有标签且指向别的提交 → abort
        - 远端有标签但本地没有 → abort（本地落后，要求先 fetch 核对）
      远端未检查（RemoteChecked=$false）时只做本地判断，不假设远端状态。
  #>
  param(
    [string]$Tag,
    [string]$HeadSha,
    [string]$LocalTagSha,
    [string]$RemoteTagSha,
    [bool]$RemoteChecked = $false
  )

  if ([string]::IsNullOrWhiteSpace($HeadSha)) {
    return @{ Action = 'abort'; Reason = '无法解析 HEAD 提交（仓库状态异常）' }
  }

  $hasLocal = -not [string]::IsNullOrWhiteSpace($LocalTagSha)
  $hasRemote = -not [string]::IsNullOrWhiteSpace($RemoteTagSha)

  if ($hasLocal) {
    if ($LocalTagSha -ne $HeadSha) {
      return @{ Action = 'abort'; Reason = "本地标签 $Tag 指向 $LocalTagSha，与当前 HEAD $HeadSha 不一致" }
    }
    if ($RemoteChecked) {
      if (-not $hasRemote) {
        return @{ Action = 'push'; Reason = "本地标签已存在且指向 HEAD，远端尚无该标签" }
      }
      if ($RemoteTagSha -ne $HeadSha) {
        return @{ Action = 'abort'; Reason = "远端标签 $Tag 指向 $RemoteTagSha，与当前 HEAD $HeadSha 不一致" }
      }
      return @{ Action = 'none'; Reason = "远端标签已存在且指向 HEAD，无需推送" }
    }
    return @{ Action = 'push'; Reason = "本地标签已存在且指向 HEAD（远端未检查）" }
  }

  if ($RemoteChecked -and $hasRemote) {
    return @{ Action = 'abort'; Reason = "远端已存在标签 $Tag，但本地没有；请先 git fetch --tags 核对版本" }
  }

  return @{ Action = 'create'; Reason = "本地无标签 $Tag，将在当前 HEAD 上新建" }
}

function Resolve-ReleasePlan {
  <#
    .SYNOPSIS
      根据远端 Release 状态与已存在的资产，决定新建 Draft / 只补传缺失 / 直接发布 / 中止。
    .DESCRIPTION
      RemoteState 只能是：
        absent    远端没有该 Release
        draft     远端有该 Release，但仍是草稿
        published 远端该 Release 已正式发布
        unknown   查询失败或状态无法判定
      已正式发布一律 abort —— 不覆盖、不改写既有正式版本。
      草稿只补传缺失资产，绝不使用 --clobber，也绝不删除已上传资产。
  #>
  param(
    [string]$Tag,
    [string]$RemoteState,
    [string[]]$ExpectedAssets = @(),
    [string[]]$RemoteAssets = @()
  )

  $expected = @($ExpectedAssets)
  $remote = @($RemoteAssets)

  if ($RemoteState -eq 'published') {
    return @{ Action = 'abort'; Reason = "Release $Tag 已正式发布；本脚本不会覆盖或改写既有正式版本"; Missing = @(); Present = $remote }
  }
  if ($RemoteState -ne 'absent' -and $RemoteState -ne 'draft') {
    return @{ Action = 'abort'; Reason = "无法确定 Release $Tag 的状态（$RemoteState）；请手动检查后再运行"; Missing = @(); Present = $remote }
  }

  $present = @($expected | Where-Object { $remote -contains $_ })
  $missing = @($expected | Where-Object { $remote -notcontains $_ })

  if ($RemoteState -eq 'absent') {
    return @{ Action = 'create_draft'; Reason = "远端没有 Release $Tag，将新建 Draft 并上传全部资产"; Missing = $missing; Present = $present }
  }
  if ($missing.Count -eq 0) {
    return @{ Action = 'complete'; Reason = "Draft $Tag 已存在且资产齐全，跳过上传，直接进入正式发布"; Missing = $missing; Present = $present }
  }
  return @{ Action = 'upload_missing'; Reason = "Draft $Tag 已存在，仅补传 $($missing.Count) 个缺失资产"; Missing = $missing; Present = $present }
}

function Get-ReleasePathRules {
  <#
    .SYNOPSIS
      返回「本次发布该提交哪些文件」的显式规则表（纯数据，便于审查与测试）。
    .DESCRIPTION
      三类规则，判定顺序固定：敏感（blocked）→ 排除（exclude）→ 纳入（include）→ 其余（blocked=无法安全判断）。
      敏感文件不采用「静默排除」，而是直接中止发布，避免把风险藏起来。
  #>
  return [pscustomobject]@{
    # 命中即中止（疑似密钥 / 凭据 / 私钥口令）
    SensitivePatterns = @(
      '(?i)\.key$',
      '(?i)\.pem$',
      '(?i)\.pfx$',
      '(?i)\.p12$',
      '(?i)\.keystore$',
      '(?i)(^|/)id_rsa',
      '(?i)(^|/)\.env($|\.)',
      '(?i)password',
      '(?i)secret',
      '(?i)credential'
    )
    # 明确的本地环境 / 本地工具 / 文档 / 构建产物：不进版本库
    ExcludePatterns = @(
      '^AGENTS\.md$',
      '^DEVELOPMENT\.md$',
      '^PROJECT_STRUCTURE\.md$',
      '^errors\.txt$',
      '^publish\.ps1$',
      '^latest\.json$',
      '^docs/',
      '^dist-portable/',
      '^dist/',
      '^node_modules/',
      '^src-tauri/target/',
      '^\.vscode/',
      '^\.idea/',
      '\.log$',
      '\.tmp$',
      '(^|/)\.DS_Store$'
    )
    # 项目源码 / 配置 / 工具脚本
    IncludePrefixes = @(
      'src/',
      'src-tauri/',
      'scripts/',
      'public/'
    )
    # 仓库根目录允许发布的单文件（白名单，不做通配）
    IncludeRootFiles = @(
      '.gitignore',
      'README.md',
      'README.zh.md',
      'RELEASE_NOTES.md',
      'index.html',
      'package.json',
      'package-lock.json',
      'tsconfig.json',
      'tsconfig.node.json',
      'vite.config.ts'
    )
  }
}

function Resolve-ReleasePathClass {
  <#
    .SYNOPSIS
      判定单个相对路径属于 include / exclude / blocked。
    .OUTPUTS
      @{ Class = 'include'|'exclude'|'blocked'; Reason = '...' }
  #>
  param([Parameter(Mandatory = $true)][string]$Path)

  $rules = Get-ReleasePathRules
  $p = $Path.Replace('\', '/')
  while ($p.StartsWith('./')) { $p = $p.Substring(2) }

  foreach ($pat in $rules.SensitivePatterns) {
    if ($p -match $pat) { return @{ Class = 'blocked'; Reason = "疑似密钥/凭据（匹配 $pat）" } }
  }
  foreach ($pat in $rules.ExcludePatterns) {
    if ($p -match $pat) { return @{ Class = 'exclude'; Reason = "本地环境/文档/产物（匹配 $pat）" } }
  }
  foreach ($prefix in $rules.IncludePrefixes) {
    if ($p.StartsWith($prefix, [StringComparison]::Ordinal)) { return @{ Class = 'include'; Reason = "项目源码（$prefix）" } }
  }
  foreach ($name in $rules.IncludeRootFiles) {
    if ($p -eq $name) { return @{ Class = 'include'; Reason = "仓库根配置文件" } }
  }
  return @{ Class = 'blocked'; Reason = "无法安全判断该文件归属（既非项目源码，也非明确的本地文件）" }
}

function Get-ReleaseFilePlan {
  <#
    .SYNOPSIS
      把 `git status --porcelain` 转成「本次发布纳入 / 排除 / 阻断」三份清单。
    .DESCRIPTION
      - 已跟踪文件的修改、删除、重命名按规则归类；
      - 未跟踪文件同样按规则归类（例如新增 .rs / .vue 会自动纳入）；
      - blocked 非空时调用方必须中止，不得静默忽略；
      - 不做任何文件系统写入。
  #>
  param([string[]]$StatusLines = @())

  $include = New-Object System.Collections.ArrayList
  $exclude = New-Object System.Collections.ArrayList
  $blocked = New-Object System.Collections.ArrayList

  foreach ($line in $StatusLines) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    if ($line.Length -lt 4) { continue }

    $x = $line.Substring(0, 1)
    $y = $line.Substring(1, 1)
    if ($x -eq '!' -and $y -eq '!') { continue }

    $raw = $line.Substring(3)
    if ($raw -match ' -> ') { $raw = ($raw -split ' -> ')[-1] }
    $raw = $raw.Trim()
    if ($raw.StartsWith('"') -and $raw.EndsWith('"') -and $raw.Length -ge 2) { $raw = $raw.Substring(1, $raw.Length - 2) }
    if ([string]::IsNullOrWhiteSpace($raw)) { continue }

    $tracked = -not ($x -eq '?' -and $y -eq '?')
    $cls = Resolve-ReleasePathClass -Path $raw

    $entry = [pscustomobject]@{
      Path    = $raw
      Status  = "$x$y"
      Tracked = $tracked
      Reason  = $cls.Reason
    }

    switch ($cls.Class) {
      'include' { [void]$include.Add($entry) }
      'exclude' { [void]$exclude.Add($entry) }
      default { [void]$blocked.Add($entry) }
    }
  }

  return [pscustomobject]@{
    Include    = @($include.ToArray())
    Exclude    = @($exclude.ToArray())
    Blocked    = @($blocked.ToArray())
    IncludePaths = @($include.ToArray() | ForEach-Object { $_.Path })
    BlockedPaths = @($blocked.ToArray() | ForEach-Object { $_.Path })
    CanPublish = ($blocked.Count -eq 0)
    Total      = ($include.Count + $exclude.Count + $blocked.Count)
  }
}

function Get-KnownLeftoverPaths {
  <#
    .SYNOPSIS
      已知遗留内容的精确路径清单（仅根目录单文件，禁止通配 / 前缀 / 目录级）。
    .DESCRIPTION
      这里是唯一的豁免入口。新增条目必须同时给出「为什么它永远不会进入发布内容」的理由，
      并由 Resolve-KnownLeftoverPlan 逐个校验文件属性，不做无条件放行。
  #>
  return @(
    '=ro'
  )
}

function Resolve-KnownLeftoverPlan {
  <#
    .SYNOPSIS
      对已知遗留路径做「精确属性校验」，决定豁免还是阻断（纯函数，无 IO）。
    .DESCRIPTION
      只有同时满足以下全部条件才豁免：
        1) 路径在 Get-KnownLeftoverPaths 白名单内（精确匹配，不区分先后斜杠）；
        2) Git 未跟踪（Tracked=false）；
        3) 未进入暂存区（Staged=false）；
        4) 文件系统上是普通文件（Kind=file，非目录、非符号链接/重解析点）；
        5) 大小为 0 字节。
      任一条件不满足即计入 Violations（阻断发布），路径不存在则计入 Absent（不豁免也不阻断）。
      本函数不修改 Get-WorkspaceState 的结果，也不参与路径分类规则。
    .PARAMETER Facts
      每个路径的事实：@{ Path; Kind='file'|'directory'|'link'|'missing'; Length; Staged; Tracked }
    #>
  param(
    [object[]]$Facts = @(),
    [string[]]$AllowedPaths = @()
  )

  $allowed = if ($AllowedPaths -and $AllowedPaths.Count -gt 0) { @($AllowedPaths) } else { @(Get-KnownLeftoverPaths) }

  $exempt = New-Object System.Collections.ArrayList
  $violations = New-Object System.Collections.ArrayList
  $absent = New-Object System.Collections.ArrayList

  foreach ($rawPath in $allowed) {
    $p = ([string]$rawPath).Replace('\', '/').Trim()
    if ([string]::IsNullOrWhiteSpace($p)) { continue }

    $fact = $null
    foreach ($f in @($Facts)) {
      if ($null -eq $f) { continue }
      if (([string]$f.Path).Replace('\', '/').Trim() -eq $p) { $fact = $f; break }
    }
    if ($null -eq $fact) {
      [void]$violations.Add([pscustomobject]@{ Path = $p; Reason = '缺少该路径的文件状态事实，无法确认它是否可以豁免' })
      continue
    }

    if ([bool]$fact.Tracked) {
      [void]$violations.Add([pscustomobject]@{ Path = $p; Reason = '该路径已被 Git 跟踪，不属于未跟踪遗留文件' })
      continue
    }
    if ([bool]$fact.Staged) {
      [void]$violations.Add([pscustomobject]@{ Path = $p; Reason = '该路径已进入暂存区，绝不能随发布带出' })
      continue
    }

    $kind = [string]$fact.Kind
    if ($kind -eq 'missing') {
      [void]$absent.Add($p)
      continue
    }
    if ($kind -eq 'directory') {
      [void]$violations.Add([pscustomobject]@{ Path = $p; Reason = '该路径是目录，不是普通文件' })
      continue
    }
    if ($kind -eq 'link') {
      [void]$violations.Add([pscustomobject]@{ Path = $p; Reason = '该路径是符号链接 / 重解析点，不是普通文件' })
      continue
    }
    if ($kind -ne 'file') {
      [void]$violations.Add([pscustomobject]@{ Path = $p; Reason = "无法识别的文件类型：$kind" })
      continue
    }

    $length = 0
    if ($null -ne $fact.Length) { $length = [int64]$fact.Length }
    if ($length -ne 0) {
      [void]$violations.Add([pscustomobject]@{ Path = $p; Reason = "该路径不是零字节（$length 字节）" })
      continue
    }

    [void]$exempt.Add([pscustomobject]@{ Path = $p; Reason = '零字节、未跟踪、普通文件' })
  }

  return [pscustomobject]@{
    Exempt         = @($exempt.ToArray())
    Violations     = @($violations.ToArray())
    Absent         = @($absent.ToArray())
    ExemptPaths    = @($exempt.ToArray() | ForEach-Object { $_.Path })
    ViolationPaths = @($violations.ToArray() | ForEach-Object { $_.Path })
    AllowedPaths   = @($allowed)
  }
}

function Get-WorkspaceResidual {
  <#
    .SYNOPSIS
      从工作区状态中扣除「已精确豁免的未跟踪路径」，得到真正残留的改动（纯函数，无 IO）。
    .DESCRIPTION
      豁免只作用于 Untracked 一类：同一路径若出现在 Staged / Unstaged，说明它已被纳入版本控制流程，
      必须原样保留为残留并阻断发布。原始状态对象不被修改。
    #>
  param(
    [object]$State,
    [string[]]$ExemptPaths = @()
  )

  $ex = @()
  foreach ($e in @($ExemptPaths)) {
    if ([string]::IsNullOrWhiteSpace([string]$e)) { continue }
    $ex += ([string]$e).Replace('\', '/').Trim()
  }

  $staged = @(@($State.Staged) | Where-Object { -not [string]::IsNullOrWhiteSpace([string]$_) })
  $unstaged = @(@($State.Unstaged) | Where-Object { -not [string]::IsNullOrWhiteSpace([string]$_) })
  $untracked = @(@($State.Untracked) | Where-Object {
      -not [string]::IsNullOrWhiteSpace([string]$_) -and ($ex -notcontains ([string]$_).Replace('\', '/').Trim())
    })

  $total = $staged.Count + $unstaged.Count + $untracked.Count
  return [pscustomobject]@{
    Staged    = $staged
    Unstaged  = $unstaged
    Untracked = $untracked
    Exempted  = @(@($State.Untracked) | Where-Object { $ex -contains ([string]$_).Replace('\', '/').Trim() })
    Total     = $total
    IsClean   = ($total -eq 0)
  }
}

function Resolve-BranchPushAction {
  <#
    .SYNOPSIS
      判断本地分支与远端的关系：能不能快进推送。
    .DESCRIPTION
      equal          → none（无需推送）
      remote 是祖先  → push（可快进）
      local 是祖先   → abort（本地落后，必须先 pull）
      都不是         → abort（已分叉，不允许自动合并或强推）
  #>
  param(
    [string]$LocalHead,
    [string]$RemoteHead,
    [bool]$RemoteIsAncestor = $false,
    [bool]$LocalIsAncestor = $false
  )

  if ([string]::IsNullOrWhiteSpace($LocalHead)) { return @{ Action = 'abort'; Reason = '无法解析本地 HEAD' } }
  if ([string]::IsNullOrWhiteSpace($RemoteHead)) { return @{ Action = 'abort'; Reason = '找不到 origin/main，无法确认远端状态' } }
  if ($LocalHead -eq $RemoteHead) { return @{ Action = 'none'; Reason = '本地与 origin/main 一致' } }
  if ($RemoteIsAncestor) { return @{ Action = 'push'; Reason = '本地领先 origin/main，可快进推送' } }
  if ($LocalIsAncestor) { return @{ Action = 'abort'; Reason = '本地落后于 origin/main，请先 git pull 后再发布' } }
  return @{ Action = 'abort'; Reason = '本地与 origin/main 已分叉，拒绝自动合并或强推' }
}

function Resolve-BranchGuard {
  <#
    .SYNOPSIS
      发布前的分支保护：只允许在 main 上发布。
    .DESCRIPTION
      任何 Git 写操作、构建或 Release 都必须发生在 main 上：
        - main            → allow
        - feature / 其他   → abort（不自动切换分支，不靠 HEAD:refs/heads/main 绕过）
        - detached HEAD   → abort
        - 无法获取分支     → abort
      纯函数：只做判断，不调用 git。
  #>
  param(
    [string]$BranchName,
    [bool]$IsDetached = $false,
    [bool]$IsKnown = $true,
    [string]$RequiredBranch = 'main'
  )

  if ((-not $IsKnown) -or [string]::IsNullOrWhiteSpace($BranchName)) {
    return @{ Action = 'abort'; Reason = '无法获取当前分支（git symbolic-ref / rev-parse 均失败），拒绝在未知状态下发布' }
  }
  if ($IsDetached -or $BranchName -eq 'HEAD') {
    return @{ Action = 'abort'; Reason = "当前处于 detached HEAD（不在任何分支上）；只允许在 $RequiredBranch 上发布" }
  }
  if ($BranchName -ne $RequiredBranch) {
    return @{ Action = 'abort'; Reason = "当前分支为 $BranchName；只允许在 $RequiredBranch 上发布（脚本不会自动切换分支，也不会把其他分支推到远端 $RequiredBranch）" }
  }
  return @{ Action = 'allow'; Reason = "当前分支为 $RequiredBranch" }
}

function Get-ReleaseCommitAllowedPaths {
  <#
    .SYNOPSIS
      Release Commit 允许包含的发布专属文件（白名单，不含任何业务源码 / 测试 / 脚本 / 文档）。
  #>
  return @(
    'package.json',
    'src-tauri/tauri.conf.json',
    'src-tauri/Cargo.toml',
    'RELEASE_NOTES.md'
  )
}

function Resolve-ReleaseCommitPolicy {
  <#
    .SYNOPSIS
      判定「待提交的文件」能否进入 Release Commit（R194 P0-3）。
    .DESCRIPTION
      日常开发是一个任务一个 Commit，Release Commit 只允许承载发布元数据：
        package.json / src-tauri/tauri.conf.json / src-tauri/Cargo.toml / RELEASE_NOTES.md
      其余任何文件（业务源码、Rust 源码、脚本、测试、文档、未知路径）一律 abort，
      既不自动提交，也不静默排除。
    .OUTPUTS
      Action = commit（只有发布专属文件）| reuse（无待提交项）| abort（含其他文件）
  #>
  param(
    [object[]]$Entries = @(),
    [string[]]$AllowedPaths = @()
  )

  $allowedSet = if ($AllowedPaths -and $AllowedPaths.Count -gt 0) { @($AllowedPaths) } else { @(Get-ReleaseCommitAllowedPaths) }

  $allow = New-Object System.Collections.ArrayList
  $violations = New-Object System.Collections.ArrayList

  foreach ($e in @($Entries)) {
    if ($null -eq $e) { continue }
    $path = if ($e -is [string]) { [string]$e } else { [string]$e.Path }
    if ([string]::IsNullOrWhiteSpace($path)) { continue }

    $p = $path.Replace('\', '/').Trim()
    while ($p.StartsWith('./')) { $p = $p.Substring(2) }
    if ($p.StartsWith('"') -and $p.EndsWith('"') -and $p.Length -ge 2) { $p = $p.Substring(1, $p.Length - 2) }
    if ([string]::IsNullOrWhiteSpace($p)) { continue }

    if ($allowedSet -contains $p) {
      [void]$allow.Add($p)
    } else {
      [void]$violations.Add([pscustomobject]@{
        Path   = $p
        Reason = '不属于发布专属文件（只允许 package.json / src-tauri/tauri.conf.json / src-tauri/Cargo.toml / RELEASE_NOTES.md）'
      })
    }
  }

  $canCommit = ($violations.Count -eq 0)
  if (-not $canCommit) {
    $action = 'abort'
    $reason = "有 $($violations.Count) 个未提交修改不属于发布专属文件，必须先各自完成独立 Git Commit 再发布"
  } elseif ($allow.Count -gt 0) {
    $action = 'commit'
    $reason = "只有 $($allow.Count) 个发布专属文件改动，可创建 Release Commit"
  } else {
    $action = 'reuse'
    $reason = '没有发布专属文件改动，复用当前 HEAD（不创建 Release Commit）'
  }

  return [pscustomobject]@{
    Action         = $action
    CanCommit      = $canCommit
    Reason         = $reason
    Allowed        = @($allow.ToArray())
    AllowedPaths   = @($allow.ToArray())
    Violations     = @($violations.ToArray())
    ViolationPaths = @($violations.ToArray() | ForEach-Object { $_.Path })
    AllowedFileList = @($allowedSet)
    Total          = ($allow.Count + $violations.Count)
  }
}
