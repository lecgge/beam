# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
    可选组件: 安装 / 检测 ViGEmBus 虚拟手柄驱动。

.DESCRIPTION
    先检测系统是否已安装 ViGEmBus (服务或 OEM 驱动包), 已安装则幂等退出。
    传入 -InstallerPath 时校验安装包存在, 并以静默方式执行安装;
    未传入时打印官方下载地址与安全校验指引。

.PARAMETER InstallerPath
    ViGEmBus 官方安装包路径 (.exe 或 .msi)。

.EXAMPLE
    .\install-vigem.ps1
    只检测并打印官方下载与校验指引。

.EXAMPLE
    .\install-vigem.ps1 -InstallerPath .\ViGEmBus_Setup_x64.exe -WhatIf
    预览静默安装动作。

.NOTES
    ViGEmBus 为可选组件。官方仓库: https://github.com/nefarius/ViGEmBus
    需要管理员权限才能安装驱动。
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$InstallerPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$OfficialReleaseUrl = 'https://github.com/nefarius/ViGEmBus/releases'
$ServiceName = 'ViGEmBus'

function Test-IsAdministrator {
    $identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object System.Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Test-ViGEmBusInstalled {
    $service = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
    if ($null -ne $service) {
        Write-Host "检测到服务: $ServiceName (状态: $($service.Status))"
        return $true
    }

    $enumOutput = & pnputil.exe /enum-drivers 2>&1
    $enumText = ($enumOutput | Out-String)
    if ($enumText -match '(?i)vigembus') {
        Write-Host '检测到 pnputil 驱动仓库中的 ViGEmBus 驱动包。'
        return $true
    }

    return $false
}

function Resolve-AbsolutePath {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$BasePath
    )

    if ([System.IO.Path]::IsPathRooted($Path)) {
        return [System.IO.Path]::GetFullPath($Path)
    }
    return [System.IO.Path]::GetFullPath((Join-Path -Path $BasePath -ChildPath $Path))
}

Write-Host '============================================'
Write-Host ' ViGEmBus 虚拟手柄驱动 (可选组件)'
Write-Host '============================================'
Write-Host ''

if (Test-ViGEmBusInstalled) {
    Write-Host 'ViGEmBus 已安装, 无需重复安装 (幂等退出)。'
    return
}

if (-not $InstallerPath) {
    Write-Host '未检测到 ViGEmBus, 且未提供 -InstallerPath。'
    Write-Host ''
    Write-Host '请从官方发布页下载安装包:'
    Write-Host "  $OfficialReleaseUrl"
    Write-Host ''
    Write-Host '下载后请先做安全校验 (不要跳过):'
    Write-Host '  1) 校验 SHA256 (与发布页给出的值比对):'
    Write-Host '       Get-FileHash -Algorithm SHA256 .\ViGEmBus_Setup_x64.exe'
    Write-Host '  2) 校验 Authenticode 数字签名:'
    Write-Host '       Get-AuthenticodeSignature .\ViGEmBus_Setup_x64.exe | Format-List Status, StatusMessage, SignerCertificate'
    Write-Host '     期望 Status = Valid, 签名者为 Nefarius Software Solutions e.U.'
    Write-Host '  3) 如签名无效或哈希不匹配, 立即删除安装包, 不要运行。'
    Write-Host ''
    Write-Host '校验通过后使用管理员 PowerShell 执行:'
    Write-Host '  .\install-vigem.ps1 -InstallerPath .\ViGEmBus_Setup_x64.exe -WhatIf'
    Write-Host '  .\install-vigem.ps1 -InstallerPath .\ViGEmBus_Setup_x64.exe'
    return
}

if (-not (Test-IsAdministrator)) {
    throw '安装 ViGEmBus 需要管理员权限。请以管理员身份打开 PowerShell 后重试。'
}

$resolvedInstaller = Resolve-AbsolutePath -Path $InstallerPath -BasePath $PSScriptRoot
if (-not (Test-Path -LiteralPath $resolvedInstaller -PathType Leaf)) {
    throw "找不到安装包: $resolvedInstaller"
}

$extension = [System.IO.Path]::GetExtension($resolvedInstaller).ToLowerInvariant()
if ($extension -notin @('.exe', '.msi')) {
    throw "不支持的安装包类型 '$extension', 仅接受 .exe 或 .msi: $resolvedInstaller"
}

$signature = Get-AuthenticodeSignature -FilePath $resolvedInstaller
if ($signature.Status -ne 'Valid') {
    Write-Warning "安装包数字签名状态为 $($signature.Status): $($signature.StatusMessage)"
    Write-Warning '请确认文件来源可信; 官方安装包应带有 Nefarius Software Solutions e.U. 的有效签名。'
}

Write-Host "安装包: $resolvedInstaller"

if (-not $PSCmdlet.ShouldProcess($resolvedInstaller, '静默安装 ViGEmBus 驱动')) {
    return
}

if ($extension -eq '.msi') {
    $argumentList = @('/i', "`"$resolvedInstaller`"", '/qn', '/norestart')
    Write-Host "执行: msiexec.exe $($argumentList -join ' ')"
    $process = Start-Process -FilePath 'msiexec.exe' -ArgumentList $argumentList -Wait -PassThru
}
else {
    $argumentList = @('/quiet', '/norestart')
    Write-Host "执行: `"$resolvedInstaller`" $($argumentList -join ' ')"
    $process = Start-Process -FilePath $resolvedInstaller -ArgumentList $argumentList -Wait -PassThru
}

if ($process.ExitCode -ne 0 -and $process.ExitCode -ne 3010) {
    throw "ViGEmBus 安装失败 (退出码 $($process.ExitCode))。"
}

if (Test-ViGEmBusInstalled) {
    Write-Host 'ViGEmBus 安装成功。'
}
else {
    Write-Warning '安装程序已结束, 但暂未检测到 ViGEmBus 服务。请重启系统后再次运行本脚本确认。'
}
