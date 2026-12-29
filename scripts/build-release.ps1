param(
    [switch]$SkipGate,
    [switch]$PortableOnly
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
Push-Location $RepoRoot

try {
    Write-Host "=== sync-tool M4 Release 打包发布流水线 ===" -ForegroundColor Cyan

    $running = Get-Process -Name "sync-tool" -ErrorAction SilentlyContinue
    if ($running) {
        $pids = ($running | Select-Object -ExpandProperty Id) -join ", "
        throw "检测到 sync-tool.exe 正在运行（PID: $pids），请先从系统托盘退出后再执行 Release 打包。"
    }

    $tauriConf = Get-Content -Path (Join-Path $RepoRoot "src-tauri\tauri.conf.json") -Raw -Encoding UTF8 | ConvertFrom-Json
    $appVersion = $tauriConf.version
    if ([string]::IsNullOrWhiteSpace($appVersion)) {
        throw "无法从 src-tauri/tauri.conf.json 读取应用版本号"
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

    Write-Host "`n[2/3] 构建 Tauri v2 Release 产物 (v$appVersion)..." -ForegroundColor Cyan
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

    $portableExe = Join-Path $RepoRoot "src-tauri\target\release\sync-tool.exe"
    if (-not (Test-Path $portableExe)) {
        throw "未找到绿色单文件产物: $portableExe"
    }
    $item = Get-Item $portableExe
    $hash = (Get-FileHash -Path $portableExe -Algorithm SHA256).Hash
    $artifacts.Add([PSCustomObject]@{
        Kind   = "Portable EXE"
        File   = $item.FullName
        SizeMB = [Math]::Round($item.Length / 1MB, 2)
        SHA256 = $hash
    })

    if (-not $PortableOnly) {
        $nsisDir = Join-Path $RepoRoot "src-tauri\target\release\bundle\nsis"
        $pattern = "sync-tool_${appVersion}_*-setup.exe"
        $installers = @()
        if (Test-Path $nsisDir) {
            $installers = @(Get-ChildItem -Path $nsisDir -Filter $pattern | Sort-Object LastWriteTime -Descending)
        }
        if ($installers.Count -eq 0) {
            throw "未找到当前版本 (v$appVersion) 的 NSIS 安装包（期望匹配 $pattern）"
        }
        foreach ($inst in $installers) {
            $hash = (Get-FileHash -Path $inst.FullName -Algorithm SHA256).Hash
            $artifacts.Add([PSCustomObject]@{
                Kind   = "NSIS Installer"
                File   = $inst.FullName
                SizeMB = [Math]::Round($inst.Length / 1MB, 2)
                SHA256 = $hash
            })
        }
    }

    $artifacts | Format-Table Kind, SizeMB, File -AutoSize
    Write-Host "SHA-256 校验值:" -ForegroundColor Green
    foreach ($a in $artifacts) {
        Write-Host "  [$($a.Kind)] $($a.SHA256)  $(Split-Path -Leaf $a.File)"
    }

    Write-Host "`nRelease 打包完成！" -ForegroundColor Green
} finally {
    Pop-Location
}
