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

function Scan-Files([string]$RelDir, [string[]]$Patterns, [hashtable]$ForbiddenRegexMap) {
    $dirPath = Join-Path $RepoRoot $RelDir
    if (-not (Test-Path $dirPath)) { return }
    $files = Get-ChildItem -Path $dirPath -Recurse -File -Include $Patterns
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

try {
    Write-Host "=== sync-tool 双栈提交前规范与分层架构门禁（Tauri v2 + React） ===" -ForegroundColor Cyan

    # 1. Git 禁提交路径检查（防止 git add -f 误提交）
    $staged = git diff --cached --name-only 2>$null
    $forbiddenPrefixes = @("docs/", ".ai-tmp/", "logs/", "node_modules/", "dist/", "src-tauri/target/", "src-tauri/gen/")
    $forbiddenExact = @("AGENTS.md", "config.toml", "state.toml")
    foreach ($file in $staged) {
        $norm = $file -replace '\\', '/'
        foreach ($prefix in $forbiddenPrefixes) {
            if ($norm.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)) {
                Add-Failure "禁提交目录文件被暂存: $norm"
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
        Write-Pass "Git 禁提交路径检查通过"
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

    # 3. 禁止垃圾桶模块（Rust + 前端）
    $rustJunk = @("utils.rs", "common.rs", "helpers.rs", "misc.rs", "util.rs")
    $rustFiles = Get-ChildItem -Path (Join-Path $RepoRoot "src-tauri\src") -Recurse -Filter "*.rs" -ErrorAction SilentlyContinue
    foreach ($f in $rustFiles) {
        if ($rustJunk -contains $f.Name.ToLowerInvariant()) {
            Add-Failure "禁止创建 Rust 垃圾桶模块: $($f.FullName)"
        }
    }

    $feJunk = @("utils.ts", "utils.tsx", "common.ts", "common.tsx", "helpers.ts", "helpers.tsx", "misc.ts", "misc.tsx", "util.ts", "util.tsx")
    $feFiles = Get-ChildItem -Path (Join-Path $RepoRoot "src") -Recurse -File -Include "*.ts", "*.tsx" -ErrorAction SilentlyContinue
    foreach ($f in $feFiles) {
        if ($feJunk -contains $f.Name.ToLowerInvariant()) {
            Add-Failure "禁止创建前端垃圾桶模块: $($f.FullName)"
        }
    }

    # 4. 双栈目录结构存在性检查
    $requiredPaths = @(
        "package.json",
        "tsconfig.json",
        "biome.json",
        "vite.config.ts",
        "src\main.tsx",
        "src\App.tsx",
        "src\api\types.ts",
        "src\api\errors.ts",
        "src\api\commands.ts",
        "src\api\events.ts",
        "src-tauri\Cargo.toml",
        "src-tauri\tauri.conf.json",
        "src-tauri\capabilities\default.json",
        "src-tauri\src\main.rs",
        "src-tauri\src\lib.rs",
        "src-tauri\src\domain\mod.rs",
        "src-tauri\src\app\mod.rs",
        "src-tauri\src\infra\mod.rs",
        "src-tauri\src\platform\mod.rs"
    )
    foreach ($required in $requiredPaths) {
        if (-not (Test-Path (Join-Path $RepoRoot $required))) {
            Add-Failure "缺少标准分层文件: $required"
        }
    }

    # 5. Rust 四层依赖红线、unsafe 边界与入口体积扫描
    Scan-Files "src-tauri\src\domain" @("*.rs") @{
        '\bcrate::(app|infra|platform)\b' = 'domain 层禁止依赖 app/infra/platform'
        '\btauri\b'                       = 'domain 层禁止依赖 tauri'
        '\btokio\b'                       = 'domain 层禁止依赖 tokio'
        '\bwindows_sys\b'                 = 'domain 层禁止依赖 windows_sys'
        '\btray_icon\b'                   = 'domain 层禁止依赖 tray_icon'
        '\bnotify::'                      = 'domain 层禁止依赖 notify'
        '\bstd::process\b'                = 'domain 层禁止调用子进程'
        '\bunsafe\b'                      = 'domain 层禁止出现 unsafe'
    }

    Scan-Files "src-tauri\src\app" @("*.rs") @{
        '\bcrate::(infra|platform)\b' = 'app 层禁止依赖 infra/platform（必须通过 domain::ports 倒置）'
        '\btauri\b'                   = 'app 层禁止依赖 tauri'
        '\btokio\b'                   = 'app 层禁止依赖 tokio'
        '\bwindows_sys\b'             = 'app 层禁止依赖 windows_sys'
        '\btray_icon\b'               = 'app 层禁止依赖 tray_icon'
        '\bnotify::'                  = 'app 层禁止依赖 notify'
        '\bstd::process\b'            = 'app 层禁止直接调用子进程'
        '\bunsafe\b'                  = 'app 层禁止出现 unsafe'
    }

    Scan-Files "src-tauri\src\infra" @("*.rs") @{
        '\bcrate::platform\b' = 'infra 层禁止依赖 platform'
        '\btauri\b'           = 'infra 层禁止依赖 tauri'
        '\btray_icon\b'       = 'infra 层禁止依赖 tray_icon'
        '\bunsafe\b'          = 'infra 层禁止出现 unsafe（unsafe 仅允许收敛在 platform 层）'
    }

    Scan-Files "src-tauri\src\platform" @("*.rs") @{
        'Command::new\s*\(\s*"git"\s*\)' = 'platform 层禁止直接执行 git 子进程'
    }

    $platformFiles = Get-ChildItem -Path (Join-Path $RepoRoot "src-tauri\src\platform") -Recurse -Filter "*.rs" -ErrorAction SilentlyContinue
    foreach ($f in $platformFiles) {
        $content = Get-Content -Path $f.FullName -Raw -Encoding UTF8
        if ($content -match '\bunsafe\b' -and $content -notmatch '//\s*SAFETY:') {
            $rel = $f.FullName.Substring($RepoRoot.Path.Length + 1)
            Add-Failure "安全规范违规 [$rel] 包含 unsafe 但缺少 // SAFETY: 不变量注释"
        }
    }

    function Check-EntryFile([string]$RelPath, [int]$MaxLines) {
        $filePath = Join-Path $RepoRoot $RelPath
        if (-not (Test-Path $filePath)) { return }
        $lines = Get-Content -Path $filePath -Encoding UTF8
        if ($lines.Count -gt $MaxLines) {
            Add-Failure "$RelPath 行数 ($($lines.Count)) 超出上限 $MaxLines 行"
        }
        $code = Strip-LineComments $lines
        for ($i = 0; $i -lt $code.Count; $i++) {
            if ($code[$i] -match '\bunsafe\b') {
                Add-Failure "$RelPath`:$($i + 1) 禁止出现 unsafe"
            }
        }
    }

    Check-EntryFile "src-tauri\src\main.rs" 30
    Check-EntryFile "src-tauri\src\lib.rs" 180

    # 6. 前端四层依赖红线与 TypeScript 逃生舱扫描
    $noRawTauriRules = @{
        '@tauri-apps/'                    = '仅 src/api/ 允许导入 @tauri-apps/*'
        '\binvoke\s*(<[^>]*>)?\s*\('      = '禁止在非 api 层裸调 Tauri invoke()'
        '\blisten\s*(<[^>]*>)?\s*\('      = '禁止在非 api 层裸调 Tauri listen()'
    }

    Scan-Files "src\pages" @("*.ts", "*.tsx") $noRawTauriRules
    Scan-Files "src\hooks" @("*.ts", "*.tsx") ($noRawTauriRules + @{
        'from\s+["''](@/|\.\./)(pages|components)/' = 'hooks 层禁止反向依赖 pages/components'
    })
    Scan-Files "src\components" @("*.ts", "*.tsx") ($noRawTauriRules + @{
        '^\s*import\s+(?!type\b).*from\s+["''](@/|\.\./\.\./|\.\./)api/' = 'components 层禁止直接依赖 src/api/ 运行时实现（仅允许 import type）'
        'from\s+["''](@/|\.\./\.\./|\.\./)pages/'                        = 'components 层禁止反向依赖 pages'
    })
    Scan-Files "src\api" @("*.ts", "*.tsx") @{
        'from\s+["''](@/|\.\./)(pages|components|hooks)/' = 'api 层禁止依赖 pages/components/hooks'
    }

    # 检查 src/App.tsx 与 src/main.tsx 也不得绕过 src/api
    foreach ($rootFe in @("src\App.tsx", "src\main.tsx")) {
        $p = Join-Path $RepoRoot $rootFe
        if (Test-Path $p) {
            $lines = Strip-LineComments (Get-Content -Path $p -Encoding UTF8)
            for ($i = 0; $i -lt $lines.Count; $i++) {
                if ($lines[$i] -match '@tauri-apps/') {
                    Add-Failure "分层红线违规 [$rootFe`:$($i + 1)] 仅 src/api/ 允许导入 @tauri-apps/*"
                }
            }
        }
    }

    # 全前端禁止 @ts-ignore / @ts-nocheck
    foreach ($f in $feFiles) {
        $raw = Get-Content -Path $f.FullName -Encoding UTF8
        $rel = $f.FullName.Substring($RepoRoot.Path.Length + 1)
        for ($i = 0; $i -lt $raw.Count; $i++) {
            if ($raw[$i] -match '@ts-ignore|@ts-nocheck') {
                Add-Failure "类型安全违规 [$rel`:$($i + 1)] 禁止使用 @ts-ignore / @ts-nocheck"
            }
        }
    }

    # 7. Tauri Capabilities 最小权限安全检查
    $capPath = Join-Path $RepoRoot "src-tauri\capabilities\default.json"
    if (Test-Path $capPath) {
        $capRaw = Get-Content -Path $capPath -Raw -Encoding UTF8
        if ($capRaw -match '"fs:' -or $capRaw -match '"shell:allow-') {
            Add-Failure "安全基线违规 [src-tauri\capabilities\default.json] 禁止向前端开放 fs:* 或 shell:allow-* 任意权限"
        }
    }

    if ($Failures.Count -eq 0) {
        Write-Pass "双栈四层依赖红线、unsafe 边界、入口行数与 Capabilities 最小权限检查全部通过"
    }

    # 8. 前端与 Rust 工具链门禁（先构前端 dist/，确保 tauri::generate_context!() 可正常校验）
    if ($StaticOnly) {
        Write-Host "[SKIP] 已指定 -StaticOnly，跳过前端与 Cargo 工具链门禁" -ForegroundColor Yellow
    } else {
        $pnpmCmd = Get-Command pnpm -ErrorAction SilentlyContinue
        if (-not $pnpmCmd) {
            Add-Failure "未检测到 pnpm，无法执行前端 Biome / tsc / build 强制门禁"
        } else {
            Write-Host "-> Running pnpm exec biome check src ..." -ForegroundColor Cyan
            pnpm exec biome check src
            if ($LASTEXITCODE -ne 0) { Add-Failure "Biome 代码规范/格式检查未通过，请运行 pnpm format" }

            Write-Host "-> Running pnpm exec tsc --noEmit ..." -ForegroundColor Cyan
            pnpm exec tsc --noEmit
            if ($LASTEXITCODE -ne 0) { Add-Failure "TypeScript 类型检查未通过" }

            Write-Host "-> Running pnpm build ..." -ForegroundColor Cyan
            pnpm build
            if ($LASTEXITCODE -ne 0) { Add-Failure "前端 Vite 生产构建失败" }
        }

        $cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
        if (-not $cargoCmd) {
            Add-Failure "未检测到 cargo 工具链，无法执行 fmt / clippy / test 强制门禁"
        } else {
            Write-Host "-> Running cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check ..." -ForegroundColor Cyan
            cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check
            if ($LASTEXITCODE -ne 0) { Add-Failure "cargo fmt 格式检查未通过，请运行 cargo fmt --manifest-path src-tauri/Cargo.toml" }

            Write-Host "-> Running cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings ..." -ForegroundColor Cyan
            cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
            if ($LASTEXITCODE -ne 0) { Add-Failure "cargo clippy 存在告警或错误" }

            Write-Host "-> Running cargo test --manifest-path src-tauri/Cargo.toml --all-targets ..." -ForegroundColor Cyan
            cargo test --manifest-path src-tauri/Cargo.toml --all-targets
            if ($LASTEXITCODE -ne 0) { Add-Failure "cargo test 单元测试或集成测试失败" }
        }
    }

    if ($Failures.Count -gt 0) {
        Write-Host "`n门禁未通过（共 $($Failures.Count) 项违规），已阻止本次提交。" -ForegroundColor Red
        exit 1
    }

    Write-Host "`n所有双栈工程规范与质量门禁均已通过！" -ForegroundColor Green
    exit 0
} finally {
    Pop-Location
}
