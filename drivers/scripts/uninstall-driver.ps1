# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
    卸载 Beam 虚拟显示器 (IddCx) 驱动。

.DESCRIPTION
    1. 查找并移除 ROOT\BeamVirtualDisplay 设备实例;
    2. 从 pnputil /enum-drivers 中定位 BeamVirtualDisplay.inf 对应的 OEM
       驱动包 (oemNN.inf) 并删除。
    所有会修改系统的操作均支持 -WhatIf / -Confirm。

.EXAMPLE
    .\uninstall-driver.ps1 -WhatIf
    预览将要移除的设备与驱动包, 不修改系统。

.EXAMPLE
    .\uninstall-driver.ps1
    实际卸载设备并删除 OEM 驱动包。

.NOTES
    需要管理员权限。
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$DeviceIdPattern = 'ROOT\BEAMVIRTUALDISPLAY*'
$TargetInfName = 'BeamVirtualDisplay.inf'

function Test-IsAdministrator {
    $identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object System.Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Invoke-PnPUtil {
    param(
        [Parameter(Mandatory = $true)][string[]]$Arguments,
        [Parameter(Mandatory = $true)][string]$Action,
        [switch]$AllowMissing
    )

    Write-Host "  pnputil $($Arguments -join ' ')"
    $output = & pnputil.exe @Arguments 2>&1
    $code = $LASTEXITCODE
    foreach ($line in $output) {
        Write-Host "    $line"
    }

    if ($code -eq 0 -or $code -eq 3010) {
        if ($code -eq 3010) {
            Write-Warning '操作成功, 但需要重启系统后才能完全生效。'
        }
        return $true
    }

    if ($AllowMissing) {
        Write-Warning "pnputil $Action 未成功 (退出码 $code), 可能目标已不存在, 继续。"
        return $false
    }
    throw "pnputil $Action 失败 (退出码 $code)。"
}

# ---------------------------------------------------------------------------
# 1. 权限检查
# ---------------------------------------------------------------------------
if (-not (Test-IsAdministrator)) {
    throw '需要管理员权限。请以管理员身份打开 PowerShell, 然后重新运行本脚本。'
}

Write-Host '============================================'
Write-Host ' Beam 虚拟显示器驱动卸载'
Write-Host '============================================'
Write-Host ''

# ---------------------------------------------------------------------------
# 2. 移除设备实例
# ---------------------------------------------------------------------------
$devices = @()
if (Get-Command -Name 'Get-PnpDevice' -ErrorAction SilentlyContinue) {
    $devices = @(
        Get-PnpDevice -ErrorAction SilentlyContinue |
            Where-Object { $_.InstanceId -like $DeviceIdPattern }
    )
}

if ($devices.Count -eq 0) {
    Write-Host "未找到 ROOT\BeamVirtualDisplay 设备实例, 跳过设备移除。"
}
else {
    foreach ($device in $devices) {
        $instanceId = $device.InstanceId
        if ($PSCmdlet.ShouldProcess($instanceId, '移除设备实例')) {
            Invoke-PnPUtil -Arguments @('/remove-device', $instanceId) -Action "移除设备 $instanceId" -AllowMissing | Out-Null
        }
    }
}

# ---------------------------------------------------------------------------
# 3. 查找并删除 OEM 驱动包
# ---------------------------------------------------------------------------
$enumOutput = & pnputil.exe /enum-drivers 2>&1
$enumText = ($enumOutput | Out-String)

# 按空行切分驱动块, 避免依赖 pnputil 的本地化字段名。
$blocks = $enumText -split '(?:\r?\n){2,}'
$oemPackages = New-Object System.Collections.Generic.List[string]
$targetInfPattern = [System.Text.RegularExpressions.Regex]::Escape($TargetInfName)

foreach ($block in $blocks) {
    if ($block -notmatch $targetInfPattern) {
        continue
    }

    $match = [System.Text.RegularExpressions.Regex]::Match(
        $block,
        '(?im)\b(oem\d+\.inf)\b'
    )
    if ($match.Success) {
        $oemInf = $match.Groups[1].Value
        if (-not $oemPackages.Contains($oemInf)) {
            $oemPackages.Add($oemInf)
        }
    }
}

if ($oemPackages.Count -eq 0) {
    Write-Host "未找到 $TargetInfName 对应的 OEM 驱动包, 跳过驱动包删除。"
}
else {
    foreach ($oemInf in $oemPackages) {
        if ($PSCmdlet.ShouldProcess($oemInf, "删除 OEM 驱动包 ($TargetInfName)")) {
            Invoke-PnPUtil -Arguments @('/delete-driver', $oemInf, '/uninstall', '/force') -Action "删除驱动包 $oemInf" -AllowMissing | Out-Null
        }
    }
}

Write-Host ''
Write-Host '卸载流程结束。建议重启系统以完成清理。'
Write-Host '如仍残留设备, 可在设备管理器中显示隐藏设备后手工卸载。'
