# scripts/publish-git.ps1
# R191-2：发布流程用到的 Git 操作封装（全部显式指定 -Root，便于在临时仓库里做隔离测试）。
#
# 设计约束：
#   - 只做「按计划暂存 → 扫描 → 提交 → 打标签 → 推送 → 校验」，绝不使用
#     git reset --hard / git clean / git checkout / git restore / 强制推送 / 标签覆盖；
#   - 任何一步失败都抛异常（调用方负责中止与恢复提示），不静默吞掉错误；
#   - 不做 git add . 之类的通吃式暂存：只接受调用方给出的显式路径清单。

function Invoke-GitRaw {
  <#
    .SYNOPSIS
      在指定仓库执行 git 命令，返回 stdout 行数组；非 0 退出时抛异常。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][string[]]$Args,
    [switch]$AllowFailure
  )

  $prevEap = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try {
    $out = & git -C $Root @Args 2>&1
    $code = $LASTEXITCODE
  } finally {
    $ErrorActionPreference = $prevEap
  }
  $lines = @(@($out) | ForEach-Object { [string]$_ })
  if ($code -ne 0 -and -not $AllowFailure) {
    throw ("git " + ($Args -join " ") + " 失败（exit $code）：" + [Environment]::NewLine + ($lines -join [Environment]::NewLine))
  }
  return [pscustomobject]@{ ExitCode = $code; Lines = $lines }
}

function Get-GitStatusLines {
  param([Parameter(Mandatory = $true)][string]$Root)
  # -uall：未跟踪文件逐个列出，而不是折叠成目录名。
  # 这是安全前提：按目录暂存会把目录里的敏感文件一起带入提交。
  $r = Invoke-GitRaw -Root $Root -Args @("-c", "core.quotepath=false", "status", "--porcelain", "-uall")
  return @($r.Lines)
}

function Get-KnownLeftoverFacts {
  <#
    .SYNOPSIS
      采集「已知遗留路径」的文件系统与 Git 事实（只读，不写文件、不改索引）。
    .DESCRIPTION
      只做事实采集，不做放行判断（判断在 publish-guard.ps1 的 Resolve-KnownLeftoverPlan）。
      每一项：Path / Kind('file'|'directory'|'link'|'missing') / Length / Staged / Tracked。
      Kind=link 覆盖符号链接与目录联接（ReparsePoint），优先于 directory 判定。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [string[]]$Paths = @(),
    [string[]]$StagedPaths = @()
  )

  $stagedSet = @()
  foreach ($s in @($StagedPaths)) {
    if ([string]::IsNullOrWhiteSpace([string]$s)) { continue }
    $stagedSet += ([string]$s).Replace('\', '/').Trim()
  }

  $out = New-Object System.Collections.ArrayList
  foreach ($rawPath in @($Paths)) {
    if ([string]::IsNullOrWhiteSpace([string]$rawPath)) { continue }
    $rel = ([string]$rawPath).Replace('\', '/').Trim()
    $full = Join-Path $Root $rel

    # 是否已被 Git 跟踪：显式取退出码，避免被后续语句覆盖。
    # PS 5.1 在 $ErrorActionPreference='Stop' 下会把原生命令的 stderr 当成终止错误，
    # 因此这里临时切到 Continue 并丢弃 stderr，只用退出码判定。
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
      $null = & git -C $Root ls-files --error-unmatch -- $rel 2>$null
      $tracked = ($LASTEXITCODE -eq 0)
    } finally {
      $ErrorActionPreference = $prevEap
    }

    $staged = ($stagedSet -contains $rel)

    if (-not (Test-Path -LiteralPath $full)) {
      [void]$out.Add([pscustomobject]@{ Path = $rel; Kind = 'missing'; Length = 0; Staged = $staged; Tracked = $tracked })
      continue
    }

    $item = Get-Item -LiteralPath $full -Force
    $isLink = [bool]($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)
    $kind = 'file'
    if ($isLink) {
      $kind = 'link'
    } elseif ($item -is [System.IO.DirectoryInfo]) {
      $kind = 'directory'
    }

    $length = 0
    if ($kind -eq 'file') { $length = [int64]$item.Length }

    [void]$out.Add([pscustomobject]@{ Path = $rel; Kind = $kind; Length = $length; Staged = $staged; Tracked = $tracked })
  }

  return @($out.ToArray())
}

function Get-GitRefSha {
  <#
    .SYNOPSIS
      解析本地引用 SHA；不存在时返回 $null（不抛异常）。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][string]$Ref
  )
  $r = Invoke-GitRaw -Root $Root -Args @("rev-parse", "--verify", "--quiet", $Ref) -AllowFailure
  if ($r.ExitCode -ne 0) { return $null }
  $line = @($r.Lines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })[0]
  if ([string]::IsNullOrWhiteSpace($line)) { return $null }
  return ([string]$line).Trim()
}

function Test-GitIsAncestor {
  <#
    .SYNOPSIS
      $Ancestor 是否为 $Descendant 的祖先（含相等时返回 $false，相等请先自行比较）。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][string]$Ancestor,
    [Parameter(Mandatory = $true)][string]$Descendant
  )
  $r = Invoke-GitRaw -Root $Root -Args @("merge-base", "--is-ancestor", $Ancestor, $Descendant) -AllowFailure
  return ($r.ExitCode -eq 0)
}

function Get-RemoteTagSha {
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][string]$Tag
  )
  $refName = "refs/tags/$Tag"
  $r = Invoke-GitRaw -Root $Root -Args @("ls-remote", "--tags", "origin", $refName)
  foreach ($line in @($r.Lines)) {
    $parts = ([string]$line) -split "\s+"
    if ($parts.Count -ge 2 -and $parts[1] -eq $refName) { return $parts[0] }
  }
  return $null
}

function Invoke-GitStagePaths {
  <#
    .SYNOPSIS
      按显式路径清单暂存（分批，避免命令行过长）。不接受空清单。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][string[]]$Paths
  )
  $list = @($Paths | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
  if ($list.Count -eq 0) { throw "内部错误：暂存路径清单为空，拒绝执行 git add。" }

  $chunkSize = 40
  for ($i = 0; $i -lt $list.Count; $i += $chunkSize) {
    $end = [Math]::Min($i + $chunkSize - 1, $list.Count - 1)
    $chunk = $list[$i..$end]
    $args = @("add", "--") + $chunk
    $null = Invoke-GitRaw -Root $Root -Args $args
  }
  return $list.Count
}

function Get-StagedPaths {
  param([Parameter(Mandatory = $true)][string]$Root)
  $r = Invoke-GitRaw -Root $Root -Args @("-c", "core.quotepath=false", "diff", "--cached", "--name-only")
  return @(@($r.Lines) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
}

function Test-StagedContentSafety {
  <#
    .SYNOPSIS
      对已暂存内容做安全扫描：私钥块、签名相关环境变量、超大文件。
    .DESCRIPTION
      只读取暂存区（git show :path），不改工作区、不写文件。
      返回 Violations 列表（每项含 Path / Reason），空列表表示通过。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [int]$MaxBytes = 20MB
  )

  $violations = New-Object System.Collections.ArrayList
  $files = Get-StagedPaths -Root $Root

  foreach ($path in $files) {
    # 体积检查（含二进制）
    $sizeRes = Invoke-GitRaw -Root $Root -Args @("cat-file", "-s", ":$path") -AllowFailure
    if ($sizeRes.ExitCode -eq 0) {
      $sizeText = ([string]($sizeRes.Lines | Select-Object -First 1)).Trim()
      $size = 0
      if ([int64]::TryParse($sizeText, [ref]$size)) {
        if ($size -gt $MaxBytes) {
          [void]$violations.Add([pscustomobject]@{ Path = $path; Reason = "文件过大（$([math]::Round($size / 1MB, 2)) MB > $([math]::Round($MaxBytes / 1MB, 0)) MB），疑似构建产物或数据文件" })
          continue
        }
        if ($size -gt 2MB) { continue }  # 大文件不再做文本扫描
      }
    }

    # 只扫描明显的文本类文件
    if ($path -match '\.(png|jpg|jpeg|gif|webp|ico|icns|woff2?|ttf|otf|zip|exe|dll|node|wasm|pdf)$') { continue }

    $contentRes = Invoke-GitRaw -Root $Root -Args @("show", ":$path") -AllowFailure
    if ($contentRes.ExitCode -ne 0) { continue }
    $content = (@($contentRes.Lines) | ForEach-Object { [string]$_ }) -join "`n"

    if ($content -match '-----BEGIN [A-Z ]*PRIVATE KEY-----') {
      [void]$violations.Add([pscustomobject]@{ Path = $path; Reason = "内容包含 PEM 私钥块" })
      continue
    }
    if ($content -match 'untrusted comment:\s*\S+\s*\r?\n\s*[A-Za-z0-9+/=]{40,}') {
      [void]$violations.Add([pscustomobject]@{ Path = $path; Reason = "内容疑似 minisign 密钥文件" })
      continue
    }
    if ($content -match 'TAURI_SIGNING_PRIVATE_KEY(_PASSWORD)?\s*=\s*\S+') {
      [void]$violations.Add([pscustomobject]@{ Path = $path; Reason = "内容包含签名私钥/口令环境变量赋值" })
      continue
    }
  }

  return [pscustomobject]@{
    Files      = @($files)
    Violations = @($violations.ToArray())
    IsSafe     = ($violations.Count -eq 0)
  }
}

function Invoke-GitCommit {
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][string]$Message
  )
  $null = Invoke-GitRaw -Root $Root -Args @("commit", "-m", $Message)
  return Get-GitRefSha -Root $Root -Ref "HEAD"
}

function New-GitTagAt {
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][string]$Tag,
    [Parameter(Mandatory = $true)][string]$Sha
  )
  $null = Invoke-GitRaw -Root $Root -Args @("tag", $Tag, $Sha)
  return (Get-GitRefSha -Root $Root -Ref "refs/tags/$Tag")
}

function Push-GitRefs {
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [Parameter(Mandatory = $true)][string[]]$RefSpecs
  )
  foreach ($spec in $RefSpecs) {
    $r = Invoke-GitRaw -Root $Root -Args @("push", "origin", $spec) -AllowFailure
    if ($r.ExitCode -ne 0) {
      $text = (@($r.Lines) | ForEach-Object { [string]$_ }) -join [Environment]::NewLine
      throw ("推送 $spec 失败（exit $($r.ExitCode)）：" + [Environment]::NewLine + $text)
    }
  }
}

function Get-GitCurrentBranch {
  <#
    .SYNOPSIS
      可靠地取当前分支：区分「在某个分支上」「detached HEAD」「无法获取」。
    .DESCRIPTION
      先用 symbolic-ref --quiet --short HEAD（detached 时退出码非 0），
      再用 rev-parse --abbrev-ref HEAD 兜底判断是否为 detached（该命令返回 "HEAD"）。
      两者都拿不到时返回 IsKnown=$false，由 Resolve-BranchGuard 中止。
  #>
  param([Parameter(Mandatory = $true)][string]$Root)

  $sym = Invoke-GitRaw -Root $Root -Args @("symbolic-ref", "--quiet", "--short", "HEAD") -AllowFailure
  if ($sym.ExitCode -eq 0) {
    $line = @($sym.Lines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }) | Select-Object -First 1
    if (-not [string]::IsNullOrWhiteSpace($line)) {
      return [pscustomobject]@{ IsKnown = $true; IsDetached = $false; Name = ([string]$line).Trim() }
    }
  }

  $ab = Invoke-GitRaw -Root $Root -Args @("rev-parse", "--abbrev-ref", "HEAD") -AllowFailure
  if ($ab.ExitCode -eq 0) {
    $line = @($ab.Lines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }) | Select-Object -First 1
    if (-not [string]::IsNullOrWhiteSpace($line)) {
      $name = ([string]$line).Trim()
      if ($name -eq 'HEAD') { return [pscustomobject]@{ IsKnown = $true; IsDetached = $true; Name = 'HEAD' } }
      return [pscustomobject]@{ IsKnown = $true; IsDetached = $false; Name = $name }
    }
  }

  return [pscustomobject]@{ IsKnown = $false; IsDetached = $false; Name = '' }
}

function Sync-RemoteMain {
  <#
    .SYNOPSIS
      刷新 refs/remotes/origin/main（只动这一个远端跟踪引用）。
    .DESCRIPTION
      只 fetch refs/heads/main 到 refs/remotes/origin/main，且**不加 +**：
      远端若被改写（非快进），fetch 失败 → 调用方中止，不退回使用旧状态。
      不改变本地分支、工作区、暂存区，不改任何网络 / 代理配置。
  #>
  param([Parameter(Mandatory = $true)][string]$Root)

  $r = Invoke-GitRaw -Root $Root -Args @("fetch", "--no-tags", "--quiet", "origin", "refs/heads/main:refs/remotes/origin/main") -AllowFailure
  if ($r.ExitCode -ne 0) {
    $text = (@($r.Lines) | ForEach-Object { [string]$_ }) -join [Environment]::NewLine
    throw ("刷新 origin/main 失败（exit $($r.ExitCode)）：" + [Environment]::NewLine + $text + [Environment]::NewLine +
      "可能原因：远端没有 main 分支、无网络、无权限或远端历史被改写。脚本不会退回使用过期的远端状态。")
  }
  return (Get-GitRefSha -Root $Root -Ref "refs/remotes/origin/main")
}

function Get-GitCommitsAhead {
  <#
    .SYNOPSIS
      统计 $Base..$Head 之间的提交数量（用于 DryRun 显示将推送多少个本地提交）。
  #>
  param(
    [Parameter(Mandatory = $true)][string]$Root,
    [string]$Base,
    [string]$Head
  )
  if ([string]::IsNullOrWhiteSpace($Base) -or [string]::IsNullOrWhiteSpace($Head)) { return $null }
  $r = Invoke-GitRaw -Root $Root -Args @("rev-list", "--count", "$Base..$Head") -AllowFailure
  if ($r.ExitCode -ne 0) { return $null }
  $line = @($r.Lines | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }) | Select-Object -First 1
  $n = 0
  if ([int]::TryParse(([string]$line).Trim(), [ref]$n)) { return $n }
  return $null
}
