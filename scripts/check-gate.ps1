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

function Get-LinesSafe([string]$FilePath) {
    if (-not (Test-Path $FilePath)) {
        return ,([string[]]@())
    }
    $content = @(Get-Content -Path $FilePath -Encoding UTF8)
    return ,([string[]]$content)
}

function Strip-Comments([string[]]$Lines) {
    $result = New-Object System.Collections.Generic.List[string]
    $inBlock = $false
    foreach ($line in $Lines) {
        $sb = New-Object System.Text.StringBuilder
        $inString = $false
        $escaped = $false
        $len = $line.Length
        $i = 0
        while ($i -lt $len) {
            $ch = $line[$i]
            $next = if (($i + 1) -lt $len) { $line[$i + 1] } else { [char]0 }
            if ($inBlock) {
                if ($ch -eq '*' -and $next -eq '/') {
                    $inBlock = $false
                    $i += 2
                    continue
                }
                $i += 1
                continue
            }
            if ($inString) {
                [void]$sb.Append($ch)
                if ($escaped) {
                    $escaped = $false
                } elseif ($ch -eq '\') {
                    $escaped = $true
                } elseif ($ch -eq '"') {
                    $inString = $false
                }
                $i += 1
                continue
            }
            if ($ch -eq '"') {
                $inString = $true
                [void]$sb.Append($ch)
                $i += 1
                continue
            }
            if ($ch -eq '/' -and $next -eq '/') {
                break
            }
            if ($ch -eq '/' -and $next -eq '*') {
                $inBlock = $true
                $i += 2
                continue
            }
            [void]$sb.Append($ch)
            $i += 1
        }
        $result.Add($sb.ToString())
    }
    return ,$result.ToArray()
}

function Get-CollapsedStatements([string[]]$CodeLines) {
    $joined = ($CodeLines -join "`n") -replace '\s+', ' '
    $parts = @($joined -split ';')
    return ,([string[]]$parts)
}

function Scan-Files(
    [string]$RelDir,
    [string[]]$Patterns,
    [hashtable]$ForbiddenRegexMap,
    [hashtable]$StatementRegexMap = $null
) {
    $dirPath = Join-Path $RepoRoot $RelDir
    if (-not (Test-Path $dirPath)) { return }
    $files = @(Get-ChildItem -Path $dirPath -Recurse -File -Include $Patterns)
    foreach ($f in $files) {
        $rawLines = Get-LinesSafe $f.FullName
        $codeLines = Strip-Comments $rawLines
        $rel = $f.FullName.Substring($RepoRoot.Path.Length + 1)
        for ($i = 0; $i -lt $codeLines.Count; $i++) {
            $line = $codeLines[$i]
            foreach ($rule in $ForbiddenRegexMap.GetEnumerator()) {
                if ($line -match $rule.Key) {
                    Add-Failure "分层红线违规 [$rel`:$($i + 1)] $($rule.Value) -> $($line.Trim())"
                }
            }
        }
        if ($null -ne $StatementRegexMap -and $StatementRegexMap.Count -gt 0) {
            $stmts = Get-CollapsedStatements $codeLines
            foreach ($stmt in $stmts) {
                $trimmed = $stmt.Trim()
                if ([string]::IsNullOrEmpty($trimmed)) { continue }
                foreach ($rule in $StatementRegexMap.GetEnumerator()) {
                    if ($trimmed -match $rule.Key) {
                        Add-Failure "分层红线违规 [$rel] $($rule.Value) -> $trimmed"
                    }
                }
            }
        }
    }
}

try {
    Write-Host "=== sync-tool 双栈提交前规范与分层架构门禁（Tauri v2 + React） ===" -ForegroundColor Cyan

    # 1. Git 禁提交路径检查（强制禁用 quotepath，防止中文路径或子目录绕过）
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    $gitDiffOut = @(git -c core.quotepath=false diff --cached --name-only 2>&1)
    $gitExit = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($gitExit -ne 0) {
        Add-Failure "执行 git diff --cached 失败（退出码 $gitExit）: $($gitDiffOut -join '; ')"
    } else {
        $forbiddenPrefixes = @("docs/", ".ai-tmp/", "logs/", "target/", "node_modules/", "dist/", "src-tauri/target/", "src-tauri/gen/")
        $forbiddenExact = @("AGENTS.md")
        $forbiddenLeaf = @("config.toml", "state.toml")
        foreach ($file in $gitDiffOut) {
            if ([string]::IsNullOrWhiteSpace($file)) { continue }
            $norm = ($file -replace '\\', '/').Trim('"')
            foreach ($prefix in $forbiddenPrefixes) {
                if ($norm.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)) {
                    Add-Failure "禁提交目录文件被暂存: $norm"
                }
            }
            if ($norm -match '(?i)(^|/)logs/') {
                Add-Failure "禁提交日志目录文件被暂存: $norm"
            }
            foreach ($exact in $forbiddenExact) {
                if ($norm.Equals($exact, [System.StringComparison]::OrdinalIgnoreCase)) {
                    Add-Failure "禁提交文件被暂存: $norm"
                }
            }
            $leaf = Split-Path -Leaf $norm
            foreach ($lf in $forbiddenLeaf) {
                if ($leaf.Equals($lf, [System.StringComparison]::OrdinalIgnoreCase)) {
                    Add-Failure "禁提交运行配置/账本文件被暂存: $norm"
                }
            }
            if ($norm.EndsWith(".log", [System.StringComparison]::OrdinalIgnoreCase)) {
                Add-Failure "日志文件被暂存: $norm"
            }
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
    $rustFiles = @(Get-ChildItem -Path (Join-Path $RepoRoot "src-tauri\src") -Recurse -Filter "*.rs" -ErrorAction SilentlyContinue)
    foreach ($f in $rustFiles) {
        if ($rustJunk -contains $f.Name.ToLowerInvariant()) {
            Add-Failure "禁止创建 Rust 垃圾桶模块: $($f.FullName)"
        }
    }

    $feJunk = @("utils.ts", "utils.tsx", "common.ts", "common.tsx", "helpers.ts", "helpers.tsx", "misc.ts", "misc.tsx", "util.ts", "util.tsx")
    $feFiles = @(Get-ChildItem -Path (Join-Path $RepoRoot "src") -Recurse -File -Include "*.ts", "*.tsx" -ErrorAction SilentlyContinue)
    foreach ($f in $feFiles) {
        if ($feJunk -contains $f.Name.ToLowerInvariant()) {
            Add-Failure "禁止创建前端垃圾桶模块: $($f.FullName)"
        }
    }

    # 4. 双栈目录结构与 Manifest 禁引依赖检查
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

    $cargoLines = Get-LinesSafe (Join-Path $RepoRoot "src-tauri\Cargo.toml")
    for ($i = 0; $i -lt $cargoLines.Count; $i++) {
        if ($cargoLines[$i] -match '^\s*(git2|libgit2-sys|tokio)\s*=') {
            Add-Failure "依赖红线违规 [src-tauri\Cargo.toml:$($i + 1)] 禁止引入 $($Matches[1])"
        }
    }
    $pkgLines = Get-LinesSafe (Join-Path $RepoRoot "package.json")
    for ($i = 0; $i -lt $pkgLines.Count; $i++) {
        if ($pkgLines[$i] -match '"(electron|@tauri-apps/plugin-fs|@tauri-apps/plugin-shell)"') {
            Add-Failure "依赖红线违规 [package.json:$($i + 1)] 禁止引入 $($Matches[1])"
        }
    }

    # 5. Rust 四层依赖红线、逐块 unsafe 审计、非测试 unwrap 禁令与入口体积扫描
    Scan-Files "src-tauri\src\domain" @("*.rs") @{
        '\bcrate::(app|infra|platform)\b' = 'domain 层禁止依赖 app/infra/platform'
        '\btauri\b'                       = 'domain 层禁止依赖 tauri'
        '\btokio\b'                       = 'domain 层禁止依赖 tokio'
        '\bwindows_sys\b'                 = 'domain 层禁止依赖 windows_sys'
        '\btray_icon\b'                   = 'domain 层禁止依赖 tray_icon'
        '\bnotify::'                      = 'domain 层禁止依赖 notify'
        '\bstd::process\b'                = 'domain 层禁止调用子进程'
        '\bunsafe\b'                      = 'domain 层禁止出现 unsafe'
    } @{
        '\buse\s+crate::\{[^}]*\b(app|infra|platform)\b' = 'domain 层禁止通过多行 use 导入 app/infra/platform'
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
    } @{
        '\buse\s+crate::\{[^}]*\b(infra|platform)\b' = 'app 层禁止通过多行 use 导入 infra/platform'
    }

    Scan-Files "src-tauri\src\infra" @("*.rs") @{
        '\bcrate::platform\b' = 'infra 层禁止依赖 platform'
        '\btauri\b'           = 'infra 层禁止依赖 tauri'
        '\btokio\b'           = 'infra 层禁止依赖 tokio'
        '\bwindows_sys\b'     = 'infra 层禁止依赖 windows_sys'
        '\btray_icon\b'       = 'infra 层禁止依赖 tray_icon'
        '\bunsafe\b'          = 'infra 层禁止出现 unsafe（unsafe 仅允许收敛在 platform 层）'
    } @{
        '\buse\s+crate::\{[^}]*\bplatform\b' = 'infra 层禁止通过多行 use 导入 platform'
    }

    Scan-Files "src-tauri\src\platform" @("*.rs") @{
        'Command::new\s*\(\s*"git(\.exe)?"\s*\)' = 'platform 层禁止直接执行 git 子进程'
    }

    # 逐处 unsafe 检查（每处代码中的 unsafe 必须在上方 5 行内或同行具备 // SAFETY: 注释）
    $platformFiles = @(Get-ChildItem -Path (Join-Path $RepoRoot "src-tauri\src\platform") -Recurse -Filter "*.rs" -ErrorAction SilentlyContinue)
    foreach ($f in $platformFiles) {
        $rawLines = Get-LinesSafe $f.FullName
        $codeLines = Strip-Comments $rawLines
        $rel = $f.FullName.Substring($RepoRoot.Path.Length + 1)
        for ($i = 0; $i -lt $codeLines.Count; $i++) {
            if ($codeLines[$i] -match '\bunsafe\b') {
                $startIdx = [Math]::Max(0, $i - 5)
                $hasSafety = $false
                for ($j = $startIdx; $j -le $i; $j++) {
                    if ($rawLines[$j] -match '//\s*SAFETY:') {
                        $hasSafety = $true
                        break
                    }
                }
                if (-not $hasSafety) {
                    Add-Failure "安全规范违规 [$rel`:$($i + 1)] 此处 unsafe 缺少就近 // SAFETY: 不变量注释"
                }
            }
        }
    }

    # 非测试 Rust 源码禁止随意 .unwrap() / .expect()
    foreach ($f in $rustFiles) {
        $rawLines = Get-LinesSafe $f.FullName
        $codeLines = Strip-Comments $rawLines
        $rel = $f.FullName.Substring($RepoRoot.Path.Length + 1)
        for ($i = 0; $i -lt $codeLines.Count; $i++) {
            if ($codeLines[$i] -match '^\s*#\[cfg\(test\)\]') {
                break
            }
            if ($codeLines[$i] -match '\.(unwrap|expect)\s*\(') {
                Add-Failure "质量红线违规 [$rel`:$($i + 1)] 非测试代码禁止使用 .$($Matches[1])()"
            }
        }
    }

    function Check-EntryFile([string]$RelPath, [int]$MaxLines) {
        $filePath = Join-Path $RepoRoot $RelPath
        if (-not (Test-Path $filePath)) { return }
        $lines = Get-LinesSafe $filePath
        if ($lines.Count -gt $MaxLines) {
            Add-Failure "$RelPath 行数 ($($lines.Count)) 超出上限 $MaxLines 行"
        }
        $code = Strip-Comments $lines
        for ($i = 0; $i -lt $code.Count; $i++) {
            if ($code[$i] -match '\bunsafe\b') {
                Add-Failure "$RelPath`:$($i + 1) 禁止出现 unsafe"
            }
        }
    }

    Check-EntryFile "src-tauri\src\main.rs" 30
    Check-EntryFile "src-tauri\src\lib.rs" 180

    # 6. 前端四层依赖红线（含多行 import/export 与全量非 api 文件）、组件体积与 TypeScript 逃生舱扫描
    $noRawTauriRules = @{
        '@tauri-apps/'                    = '仅 src/api/ 允许导入 @tauri-apps/*'
        '\binvoke\s*(<[^>]*>)?\s*\('      = '禁止在非 api 层裸调 Tauri invoke()'
        '\blisten\s*(<[^>]*>)?\s*\('      = '禁止在非 api 层裸调 Tauri listen()'
    }
    $noRuntimeApiStmt = @{
        '^(import|export)\s+(?!type\b).*?\bfrom\s+["''](@/|(\.\./)+)api/' = '禁止直接运行时导入 src/api/（仅允许 import/export type）'
        '\bimport\s*\(\s*["''](@/|(\.\./)+)api/'                          = '禁止动态 import() 绕过 hooks 层访问 src/api/'
    }

    Scan-Files "src\pages" @("*.ts", "*.tsx") $noRawTauriRules $noRuntimeApiStmt
    Scan-Files "src\hooks" @("*.ts", "*.tsx") ($noRawTauriRules + @{
        'from\s+["''](@/|(\.\./)+)(pages|components)/' = 'hooks 层禁止反向依赖 pages/components'
    }) @{
        '\bfrom\s+["''](@/|(\.\./)+)(pages|components)/' = 'hooks 层禁止反向依赖 pages/components'
    }
    Scan-Files "src\components" @("*.ts", "*.tsx") ($noRawTauriRules + @{
        'from\s+["''](@/|(\.\./)+)pages/' = 'components 层禁止反向依赖 pages'
    }) ($noRuntimeApiStmt + @{
        '\bfrom\s+["''](@/|(\.\./)+)pages/' = 'components 层禁止反向依赖 pages'
    })
    Scan-Files "src\api" @("*.ts", "*.tsx") @{
        'from\s+["''](@/|(\.\./)+)(pages|components|hooks)/' = 'api 层禁止依赖 pages/components/hooks'
    } @{
        '\bfrom\s+["''](@/|(\.\./)+)(pages|components|hooks)/' = 'api 层禁止依赖 pages/components/hooks'
    }

    # 全量扫描所有非 src/api/ 的前端文件，防止根目录或新建目录绕过 IPC 边界
    foreach ($f in $feFiles) {
        $rel = $f.FullName.Substring($RepoRoot.Path.Length + 1)
        $normRel = $rel -replace '\\', '/'
        $raw = Get-LinesSafe $f.FullName
        $code = Strip-Comments $raw

        if (-not $normRel.StartsWith("src/api/", [System.StringComparison]::OrdinalIgnoreCase)) {
            for ($i = 0; $i -lt $code.Count; $i++) {
                foreach ($rule in $noRawTauriRules.GetEnumerator()) {
                    if ($code[$i] -match $rule.Key) {
                        Add-Failure "分层红线违规 [$rel`:$($i + 1)] $($rule.Value) -> $($code[$i].Trim())"
                    }
                }
            }
        }

        if (($normRel.StartsWith("src/components/", [System.StringComparison]::OrdinalIgnoreCase) -or
             $normRel.StartsWith("src/pages/", [System.StringComparison]::OrdinalIgnoreCase)) -and
            $normRel.EndsWith(".tsx", [System.StringComparison]::OrdinalIgnoreCase) -and
            $raw.Count -gt 250) {
            Add-Failure "组件体积超限 [$rel] 行数 ($($raw.Count)) 超出上限 250 行"
        }

        for ($i = 0; $i -lt $raw.Count; $i++) {
            if ($raw[$i] -match '@ts-ignore|@ts-nocheck') {
                Add-Failure "类型安全违规 [$rel`:$($i + 1)] 禁止使用 @ts-ignore / @ts-nocheck"
            }
        }
    }

    # 7. 全量 Tauri Capabilities 最小权限安全检查（解析全部 capabilities/*.json）
    $capDir = Join-Path $RepoRoot "src-tauri\capabilities"
    $capFiles = @(Get-ChildItem -Path $capDir -Filter "*.json" -File -ErrorAction SilentlyContinue)
    if ($capFiles.Count -eq 0) {
        Add-Failure "安全基线违规：缺少 src-tauri/capabilities/*.json 权限声明文件"
    }
    foreach ($cf in $capFiles) {
        $rel = $cf.FullName.Substring($RepoRoot.Path.Length + 1)
        try {
            $capObj = Get-Content -Path $cf.FullName -Raw -Encoding UTF8 | ConvertFrom-Json
            foreach ($w in @($capObj.windows)) {
                if ($w -eq "*") {
                    Add-Failure "安全基线违规 [$rel] 禁止使用通配符 windows: [""*""]"
                }
            }
            foreach ($perm in @($capObj.permissions)) {
                $permName = if ($perm -is [string]) { $perm } else { [string]$perm.identifier }
                if ($permName -match '^(fs|shell|opener|process):') {
                    Add-Failure "安全基线违规 [$rel] 禁止向前端开放高危插件权限: $permName"
                }
            }
        } catch {
            Add-Failure "权限文件解析失败 [$rel]: $($_.Exception.Message)"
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
