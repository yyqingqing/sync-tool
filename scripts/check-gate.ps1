param(
    [switch]$StaticOnly
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
Push-Location $RepoRoot

$Failures = New-Object System.Collections.Generic.List[string]

function Add-Failure([string]$Message) {
    Write-Host "[FAIL] $Message" -ForegroundColor Red
    $Failures.Add($Message)
}

function Write-Pass([string]$Message) {
    Write-Host "[PASS] $Message" -ForegroundColor Green
}

try {
    Write-Host "=== sync-tool 提交前规范与分层架构门禁 ===" -ForegroundColor Cyan

    # 1. 禁止提交的本地文件检查（防止 git add -f 误提交）
    $staged = git diff --cached --name-only 2>$null
    $forbiddenPrefixes = @("docs/", ".ai-tmp/", "logs/")
    $forbiddenExact = @("AGENTS.md", "config.toml")
    foreach ($file in $staged) {
        $norm = $file -replace '\\', '/'
        foreach ($prefix in $forbiddenPrefixes) {
            if ($norm.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)) {
                Add-Failure "禁提交目录文件被暂存: $norm（docs/、.ai-tmp/ 严禁纳入 Git）"
            }
        }
        foreach ($exact in $forbiddenExact) {
            if ($norm.Equals($exact, [System.StringComparison]::OrdinalIgnoreCase)) {
                Add-Failure "禁提交文件被暂存: $norm"
            }
        }
        if ($norm.EndsWith(".log", [System.StringComparison]::OrdinalIgnoreCase)) {
            Add-Failure "日志文件被暂存: $norm"
        }
    }
    if ($Failures.Count -eq 0) {
        Write-Pass "Git 禁提交路径检查通过（docs/、.ai-tmp/、AGENTS.md 未进入暂存区）"
    }

    # 2. AGENTS.md Antigravity 大小限制检查（硬上限 24,000 bytes）
    $agentsFile = Join-Path $RepoRoot "AGENTS.md"
    if (Test-Path $agentsFile) {
        $size = (Get-Item $agentsFile).Length
        if ($size -ge 24000) {
            Add-Failure "AGENTS.md 大小 ($size bytes) 超出 Antigravity 单文件 24,000 bytes 上限！"
        } else {
            Write-Pass "AGENTS.md 大小检查通过 ($size / 24,000 bytes)"
        }
    }

    # 3. 禁止垃圾桶模块（utils/common/helpers/misc）
    $junkNames = @("utils.rs", "common.rs", "helpers.rs", "misc.rs", "util.rs")
    $srcFiles = Get-ChildItem -Path (Join-Path $RepoRoot "src") -Recurse -Filter "*.rs" -ErrorAction SilentlyContinue
    foreach ($f in $srcFiles) {
        if ($junkNames -contains $f.Name.ToLowerInvariant()) {
            Add-Failure "禁止创建垃圾桶模块: $($f.FullName)"
        }
    }

    # 4. 四层目录结构存在性检查
    foreach ($required in @("src\lib.rs", "src\main.rs", "src\domain\mod.rs", "src\app\mod.rs", "src\infra\mod.rs", "src\platform\mod.rs")) {
        if (-not (Test-Path (Join-Path $RepoRoot $required))) {
            Add-Failure "缺少标准分层文件: $required"
        }
    }

    # 5. 四层单向依赖红线与 unsafe 越界静态扫描
    function Strip-LineComments([string[]]$Lines) {
        $result = New-Object System.Collections.Generic.List[string]
        foreach ($line in $Lines) {
            $trimmed = $line.Trim()
            if ($trimmed.StartsWith("//")) {
                $result.Add("")
            } else {
                $result.Add($line)
            }
        }
        return $result
    }

    function Scan-Layer([string]$RelDir, [hashtable]$ForbiddenRegexMap) {
        $dirPath = Join-Path $RepoRoot $RelDir
        if (-not (Test-Path $dirPath)) { return }
        $files = Get-ChildItem -Path $dirPath -Recurse -Filter "*.rs"
        foreach ($f in $files) {
            $rawLines = Get-Content -Path $f.FullName -Encoding UTF8
            $codeLines = Strip-LineComments $rawLines
            $rel = $f.FullName.Substring($RepoRoot.Path.Length + 1)
            for ($i = 0; $i -lt $codeLines.Count; $i++) {
                $line = $codeLines[$i]
                foreach ($rule in $ForbiddenRegexMap.GetEnumerator()) {
                    if ($line -match $rule.Key) {
                        Add-Failure "分层红线违规 [$rel`:$($i + 1)] $($rule.Value) -> $($line.Trim())"
                    }
                }
            }
        }
    }

    Scan-Layer "src\domain" @{
        '\bcrate::(app|infra|platform)\b' = 'domain 层禁止依赖 app/infra/platform'
        '\bwindows_sys\b'                 = 'domain 层禁止依赖 windows_sys'
        '\btray_icon\b'                   = 'domain 层禁止依赖 tray_icon'
        '\bnotify::'                      = 'domain 层禁止依赖 notify'
        '\bstd::process\b'                = 'domain 层禁止调用子进程'
        '\bunsafe\b'                      = 'domain 层禁止出现 unsafe'
    }

    Scan-Layer "src\app" @{
        '\bcrate::(infra|platform)\b' = 'app 层禁止依赖 infra/platform（必须通过 domain::ports 倒置）'
        '\bwindows_sys\b'             = 'app 层禁止依赖 windows_sys'
        '\btray_icon\b'               = 'app 层禁止依赖 tray_icon'
        '\bnotify::'                  = 'app 层禁止依赖 notify'
        '\bstd::process\b'            = 'app 层禁止直接调用子进程'
        '\bunsafe\b'                  = 'app 层禁止出现 unsafe'
    }

    Scan-Layer "src\infra" @{
        '\bcrate::platform\b' = 'infra 层禁止依赖 platform'
        '\btray_icon\b'       = 'infra 层禁止依赖 tray_icon'
        '\bunsafe\b'          = 'infra 层禁止出现 unsafe（unsafe 仅允许收敛在 platform 层）'
    }

    Scan-Layer "src\platform" @{
        'Command::new\s*\(\s*"git"\s*\)' = 'platform 层禁止直接执行 git 子进程'
    }

    # 检查 platform 层中含 unsafe 的文件必须包含 // SAFETY: 注释
    $platformFiles = Get-ChildItem -Path (Join-Path $RepoRoot "src\platform") -Recurse -Filter "*.rs" -ErrorAction SilentlyContinue
    foreach ($f in $platformFiles) {
        $content = Get-Content -Path $f.FullName -Raw -Encoding UTF8
        if ($content -match '\bunsafe\b' -and $content -notmatch '//\s*SAFETY:') {
            $rel = $f.FullName.Substring($RepoRoot.Path.Length + 1)
            Add-Failure "安全规范违规 [$rel] 包含 unsafe 但缺少 // SAFETY: 不变量注释"
        }
    }

    # 检查 src/main.rs 保持薄入口（<= 180 行且无 unsafe）
    $mainFile = Join-Path $RepoRoot "src\main.rs"
    if (Test-Path $mainFile) {
        $mainLines = Get-Content -Path $mainFile -Encoding UTF8
        if ($mainLines.Count -gt 180) {
            Add-Failure "src\main.rs 行数 ($($mainLines.Count)) 超出薄入口上限 180 行，请将逻辑下沉到 app/platform 层"
        }
        $mainCode = Strip-LineComments $mainLines
        for ($i = 0; $i -lt $mainCode.Count; $i++) {
            if ($mainCode[$i] -match '\bunsafe\b') {
                Add-Failure "src\main.rs:$($i + 1) 禁止出现 unsafe"
            }
        }
    }

    if ($Failures.Count -eq 0) {
        Write-Pass "四层架构依赖红线、unsafe 边界与 main.rs 精简检查全部通过"
    }

    # 6. Rust 工具链门禁（fmt / clippy / test）
    if ($StaticOnly) {
        Write-Host "[SKIP] 已指定 -StaticOnly，跳过 cargo fmt / clippy / test" -ForegroundColor Yellow
    } else {
        $cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
        if (-not $cargoCmd) {
            Add-Failure "未检测到 cargo 工具链，无法执行 fmt / clippy / test 强制门禁（请先安装 Rustup 后再提交）"
        } else {
            Write-Host "-> Running cargo fmt --all -- --check ..." -ForegroundColor Cyan
            cargo fmt --all -- --check
            if ($LASTEXITCODE -ne 0) { Add-Failure "cargo fmt 格式检查未通过，请先执行 cargo fmt" }

            Write-Host "-> Running cargo clippy --all-targets -- -D warnings ..." -ForegroundColor Cyan
            cargo clippy --all-targets -- -D warnings
            if ($LASTEXITCODE -ne 0) { Add-Failure "cargo clippy 存在告警或错误" }

            Write-Host "-> Running cargo test --all-targets ..." -ForegroundColor Cyan
            cargo test --all-targets
            if ($LASTEXITCODE -ne 0) { Add-Failure "cargo test 单元测试或集成测试失败" }
        }
    }

    if ($Failures.Count -gt 0) {
        Write-Host "`n门禁未通过（共 $($Failures.Count) 项违规），已阻止本次提交。" -ForegroundColor Red
        exit 1
    }

    Write-Host "`n所有工程规范与质量门禁均已通过！" -ForegroundColor Green
    exit 0
} finally {
    Pop-Location
}
