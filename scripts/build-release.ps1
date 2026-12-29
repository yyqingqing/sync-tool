param(
    [switch]$SkipGate,
    [switch]$PortableOnly
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
Push-Location $RepoRoot

try {
    Write-Host "=== sync-tool Release 打包发布流水线 ===" -ForegroundColor Cyan

    $tauriConf = Get-Content -Path (Join-Path $RepoRoot "src-tauri\tauri.conf.json") -Raw -Encoding UTF8 | ConvertFrom-Json
    $productName = if ([string]::IsNullOrWhiteSpace($tauriConf.productName)) { "sync-tool" } else { [string]$tauriConf.productName }
    $appVersion = [string]$tauriConf.version
    if ([string]::IsNullOrWhiteSpace($appVersion)) {
        throw "无法从 src-tauri/tauri.conf.json 读取应用版本号"
    }

    # Three-way version parity check: tauri.conf.json == src-tauri/Cargo.toml == package.json
    $pkgJson = Get-Content -Path (Join-Path $RepoRoot "package.json") -Raw -Encoding UTF8 | ConvertFrom-Json
    $pkgVersion = [string]$pkgJson.version
    $cargoToml = Get-Content -Path (Join-Path $RepoRoot "src-tauri\Cargo.toml") -Raw -Encoding UTF8
    $cargoMatch = [regex]::Match($cargoToml, '(?ms)^\[package\].*?^version\s*=\s*"([^"]+)"')
    $cargoVersion = if ($cargoMatch.Success) { $cargoMatch.Groups[1].Value } else { "" }
    if ($appVersion -ne $pkgVersion -or $appVersion -ne $cargoVersion) {
        throw "三端版本号不一致：tauri.conf.json=$appVersion, Cargo.toml=$cargoVersion, package.json=$pkgVersion"
    }
    Write-Host "[OK] 三端版本号一致: $productName v$appVersion" -ForegroundColor Green

    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    $dirtyLines = @(git -c core.quotepath=false status --porcelain 2>&1)
    $gitExit = $LASTEXITCODE
    $ErrorActionPreference = $prevPref
    if ($gitExit -eq 0 -and $dirtyLines.Count -gt 0) {
        Write-Host "[WARN] 当前 Git 工作区存在未提交改动（$($dirtyLines.Count) 项），建议正式发布前先提交以保证产物可追溯。" -ForegroundColor Yellow
    }

    $running = Get-Process -Name $productName -ErrorAction SilentlyContinue
    if ($running) {
        $pids = ($running | Select-Object -ExpandProperty Id) -join ", "
        throw "检测到 $productName.exe 正在运行（PID: $pids），请先从系统托盘退出后再执行 Release 打包。"
    }

    if (-not $SkipGate) {
        Write-Host "`n[1/3] 执行全量双栈质量门禁 (scripts/check-gate.ps1)..." -ForegroundColor Cyan
        & (Join-Path $PSScriptRoot "check-gate.ps1")
        if ($LASTEXITCODE -ne 0) {
            throw "质量门禁未通过，已中止 Release 构建。"
        }
    } else {
        Write-Host "`n[1/3] 已指定 -SkipGate，跳过门禁检查" -ForegroundColor Yellow
    }

    $nsisDir = Join-Path $RepoRoot "src-tauri\target\release\bundle\nsis"
    $installerPattern = "${productName}_${appVersion}_*-setup.exe"
    if (-not $PortableOnly -and (Test-Path $nsisDir)) {
        $staleInstallers = @(Get-ChildItem -Path $nsisDir -Filter $installerPattern -ErrorAction SilentlyContinue)
        foreach ($stale in $staleInstallers) {
            Remove-Item -Path $stale.FullName -Force
        }
    }

    $buildStart = Get-Date
    Write-Host "`n[2/3] 构建 Tauri v2 Release 产物 ($productName v$appVersion)..." -ForegroundColor Cyan
    if ($PortableOnly) {
        pnpm tauri build --no-bundle
    } else {
        pnpm tauri build
    }
    if ($LASTEXITCODE -ne 0) {
        throw "pnpm tauri build 失败（退出码 $LASTEXITCODE）"
    }

    Write-Host "`n[3/3] 校验并汇总发布产物与 SHA-256..." -ForegroundColor Cyan
    $artifacts = New-Object System.Collections.Generic.List[object]
    $freshThreshold = $buildStart.AddSeconds(-2)

    $portableExe = Join-Path $RepoRoot "src-tauri\target\release\${productName}.exe"
    if (-not (Test-Path $portableExe)) {
        throw "未找到绿色单文件产物: $portableExe"
    }
    $item = Get-Item $portableExe
    if ($item.LastWriteTime -lt $freshThreshold) {
        throw "绿色单文件产物时间戳早于本次构建开始时间（$($item.LastWriteTime) < $freshThreshold），疑似陈旧产物"
    }
    $hash = (Get-FileHash -Path $portableExe -Algorithm SHA256).Hash
    $artifacts.Add([PSCustomObject]@{
        Kind   = "Portable EXE"
        File   = $item.FullName
        SizeMB = [Math]::Round($item.Length / 1MB, 2)
        SHA256 = $hash
    })

    if (-not $PortableOnly) {
        $installers = @()
        if (Test-Path $nsisDir) {
            $installers = @(Get-ChildItem -Path $nsisDir -Filter $installerPattern | Sort-Object LastWriteTime -Descending)
        }
        if ($installers.Count -eq 0) {
            throw "未找到当前版本 (v$appVersion) 的 NSIS 安装包（期望匹配 $installerPattern）"
        }
        foreach ($inst in $installers) {
            if ($inst.LastWriteTime -lt $freshThreshold) {
                throw "NSIS 安装包时间戳早于本次构建开始时间（$($inst.LastWriteTime) < $freshThreshold），疑似陈旧产物"
            }
            $hash = (Get-FileHash -Path $inst.FullName -Algorithm SHA256).Hash
            $artifacts.Add([PSCustomObject]@{
                Kind   = "NSIS Installer"
                File   = $inst.FullName
                SizeMB = [Math]::Round($inst.Length / 1MB, 2)
                SHA256 = $hash
            })
        }
    }

    $sumsPath = Join-Path $RepoRoot "src-tauri\target\release\SHA256SUMS.txt"
    $sumsLines = foreach ($a in $artifacts) {
        "$($a.SHA256)  $(Split-Path -Leaf $a.File)"
    }
    [System.IO.File]::WriteAllText(
        $sumsPath,
        ($sumsLines -join "`n") + "`n",
        (New-Object System.Text.UTF8Encoding($false))
    )

    $artifacts | Format-Table Kind, SizeMB, File -AutoSize
    Write-Host "SHA-256 校验值（已写入 $sumsPath）:" -ForegroundColor Green
    foreach ($a in $artifacts) {
        Write-Host "  [$($a.Kind)] $($a.SHA256)  $(Split-Path -Leaf $a.File)"
    }

    Write-Host "`nRelease 打包完成！" -ForegroundColor Green
} finally {
    Pop-Location
}
