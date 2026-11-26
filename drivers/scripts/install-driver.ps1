# SPDX-License-Identifier: MIT OR Apache-2.0
<#
.SYNOPSIS
    安装 Beam 虚拟显示器 (IddCx) 驱动。

.DESCRIPTION
    检查管理员权限与 INF 完整性, 可选创建/复用测试代码签名证书并加入信任存储,
    然后通过 pnputil 将驱动包加入驱动仓库, 并在需要时创建 ROOT\BeamVirtualDisplay
    设备节点。所有会修改系统的操作均支持 -WhatIf / -Confirm。

.PARAMETER InfPath
    BeamVirtualDisplay.inf 的路径。相对路径以本脚本所在目录为基准。
    默认值: ..\iddcx\BeamVirtualDisplay.inf

.PARAMETER TestSign
    创建或复用自签代码签名证书, 并导入 LocalMachine\Root 与
    LocalMachine\TrustedPublisher, 用于测试签名阶段。

.PARAMETER CertSubject
    测试证书主题。默认: CN=Beam Virtual Display Test

.EXAMPLE
    .\install-driver.ps1 -WhatIf
    预览安装动作, 不修改系统。

.EXAMPLE
    .\install-driver.ps1 -TestSign
    创建/信任测试证书后安装驱动。

.NOTES
    需要 Windows 10 1903+ / Windows 11 与管理员权限。
    测试签名还需要先执行: bcdedit /set testsigning on, 然后重启。
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$InfPath = '..\iddcx\BeamVirtualDisplay.inf',
    [switch]$TestSign,
    [string]$CertSubject = 'CN=Beam Virtual Display Test'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$DeviceInstanceId = 'ROOT\BeamVirtualDisplay'
$DeviceIdPattern = 'ROOT\BEAMVIRTUALDISPLAY*'

function Test-IsAdministrator {
    $identity = [System.Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object System.Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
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

function Invoke-PnPUtil {
    param(
        [Parameter(Mandatory = $true)][string[]]$Arguments,
        [Parameter(Mandatory = $true)][string]$Action
    )

    Write-Host "  pnputil $($Arguments -join ' ')"
    $output = & pnputil.exe @Arguments 2>&1
    $code = $LASTEXITCODE
    foreach ($line in $output) {
        Write-Host "    $line"
    }

    if ($code -eq 3010) {
        Write-Warning '操作成功, 但需要重启系统后才能完全生效。'
        return
    }
    if ($code -ne 0) {
        throw "pnputil $Action 失败 (退出码 $code)。"
    }
}

function Find-DevCon {
    $command = Get-Command -Name 'devcon.exe' -ErrorAction SilentlyContinue
    if ($null -ne $command) {
        return $command.Source
    }

    $programFilesX86 = ${env:ProgramFiles(x86)}
    if (-not $programFilesX86) {
        return $null
    }

    $toolsRoot = Join-Path -Path $programFilesX86 -ChildPath 'Windows Kits\10\Tools'
    if (-not (Test-Path -LiteralPath $toolsRoot -PathType Container)) {
        return $null
    }

    $candidate = Get-ChildItem -Path $toolsRoot -Recurse -Filter 'devcon.exe' -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } |
        Select-Object -First 1
    if ($null -ne $candidate) {
        return $candidate.FullName
    }
    return $null
}

function Install-TestCertificate {
    param([Parameter(Mandatory = $true)][string]$Subject)

    $certificate = Get-ChildItem -Path 'Cert:\LocalMachine\My' -ErrorAction SilentlyContinue |
        Where-Object { $_.Subject -eq $Subject -and $_.HasPrivateKey } |
        Sort-Object -Property NotAfter -Descending |
        Select-Object -First 1

    if ($null -eq $certificate) {
        Write-Host "创建自签代码签名证书: $Subject"
        $certificate = New-SelfSignedCertificate `
            -Type CodeSigningCert `
            -Subject $Subject `
            -CertStoreLocation 'Cert:\LocalMachine\My' `
            -HashAlgorithm SHA256 `
            -KeyLength 2048 `
            -KeyExportPolicy Exportable `
            -NotAfter (Get-Date).AddYears(3)
    }
    else {
        Write-Host "复用已有证书: $($certificate.Thumbprint)"
    }

    $tempCer = Join-Path -Path ([System.IO.Path]::GetTempPath()) -ChildPath (
        'beam-testcert-{0}.cer' -f [Guid]::NewGuid().ToString('N')
    )

    try {
        Export-Certificate -Cert $certificate -FilePath $tempCer -Type CERT | Out-Null
        foreach ($storeName in @('Root', 'TrustedPublisher')) {
            $storePath = "Cert:\LocalMachine\$storeName"
            $alreadyThere = Get-ChildItem -Path $storePath -ErrorAction SilentlyContinue |
                Where-Object { $_.Thumbprint -eq $certificate.Thumbprint }

            if ($null -eq $alreadyThere) {
                Import-Certificate -FilePath $tempCer -CertStoreLocation $storePath | Out-Null
                Write-Host "  已导入证书到 $storePath"
            }
            else {
                Write-Host "  证书已存在于 $storePath"
            }
        }
    }
    finally {
        Remove-Item -LiteralPath $tempCer -Force -ErrorAction SilentlyContinue
    }

    return $certificate
}

# ---------------------------------------------------------------------------
# 1. 权限与输入检查
# ---------------------------------------------------------------------------
if (-not (Test-IsAdministrator)) {
    throw '需要管理员权限。请以管理员身份打开 PowerShell, 然后重新运行本脚本。'
}

$resolvedInf = Resolve-AbsolutePath -Path $InfPath -BasePath $PSScriptRoot
if (-not (Test-Path -LiteralPath $resolvedInf -PathType Leaf)) {
    throw "找不到 INF 文件: $resolvedInf`n请先构建驱动, 或通过 -InfPath 指定正确路径。"
}
if ([System.IO.Path]::GetExtension($resolvedInf) -ne '.inf') {
    throw "InfPath 必须指向 .inf 文件: $resolvedInf"
}

Write-Host '============================================'
Write-Host ' Beam 虚拟显示器驱动安装'
Write-Host '============================================'
Write-Host "INF: $resolvedInf"
Write-Host "测试签名: $TestSign"
Write-Host ''

# ---------------------------------------------------------------------------
# 2. 可选: 测试签名证书
# ---------------------------------------------------------------------------
$testCertificate = $null
$catFile = $null

if ($TestSign) {
    $certTarget = "Cert:\LocalMachine (My/Root/TrustedPublisher), 主题 '$CertSubject'"
    if ($PSCmdlet.ShouldProcess($certTarget, '创建或复用测试代码签名证书并加入信任存储')) {
        $testCertificate = Install-TestCertificate -Subject $CertSubject

        $infDirectory = Split-Path -Parent $resolvedInf
        $catFile = Get-ChildItem -Path $infDirectory -Filter '*.cat' -File -ErrorAction SilentlyContinue |
            Select-Object -First 1

        if ($null -ne $catFile) {
            $signtoolCommand = Get-Command -Name 'signtool.exe' -ErrorAction SilentlyContinue
            if ($null -ne $signtoolCommand) {
                if ($PSCmdlet.ShouldProcess($catFile.FullName, '使用测试证书签名驱动目录文件')) {
                    & $signtoolCommand.Source sign /fd SHA256 /s My /sha1 $testCertificate.Thumbprint $catFile.FullName
                    if ($LASTEXITCODE -ne 0) {
                        Write-Warning "signtool 签名失败 (退出码 $LASTEXITCODE), 请手工签名 $($catFile.FullName)。"
                    }
                }
            }
            else {
                Write-Warning '未找到 signtool.exe, 跳过 .cat 签名。请从 Windows SDK 安装签名工具后手工签名。'
            }
        }
        else {
            Write-Warning 'INF 目录中没有 .cat 文件, 跳过签名。请先构建并生成驱动目录文件。'
        }

        Write-Warning "已准备测试证书。请执行 'bcdedit /set testsigning on' 并重启, 否则内核不会加载测试签名驱动。"
        Write-Host ''
    }
}

# ---------------------------------------------------------------------------
# 3. 添加驱动包
# ---------------------------------------------------------------------------
if ($PSCmdlet.ShouldProcess($resolvedInf, '向系统驱动仓库添加并安装驱动包')) {
    Invoke-PnPUtil -Arguments @('/add-driver', $resolvedInf, '/install') -Action '添加驱动包'
}

# ---------------------------------------------------------------------------
# 4. 创建 ROOT 设备节点 (幂等)
# ---------------------------------------------------------------------------
$existingDevices = @()
if (Get-Command -Name 'Get-PnpDevice' -ErrorAction SilentlyContinue) {
    $existingDevices = @(
        Get-PnpDevice -ErrorAction SilentlyContinue |
            Where-Object { $_.InstanceId -like $DeviceIdPattern }
    )
}

if ($existingDevices.Count -gt 0) {
    Write-Host "设备节点已存在 ($($existingDevices[0].InstanceId)), 跳过创建。"
}
else {
    $devconPath = Find-DevCon
    if ($null -ne $devconPath) {
        if ($PSCmdlet.ShouldProcess($DeviceInstanceId, '创建 ROOT 设备节点')) {
            Write-Host "使用 devcon 创建设备节点: $DeviceInstanceId"
            & $devconPath install $resolvedInf $DeviceInstanceId
            $devconExit = $LASTEXITCODE
            if ($devconExit -ne 0) {
                throw "devcon 创建设备节点失败 (退出码 $devconExit)。"
            }
        }
    }
    else {
        Write-Warning @"
未找到 devcon.exe, 无法自动创建 ROOT 设备节点。请手工执行 (管理员):

    devcon.exe install "$resolvedInf" "$DeviceInstanceId"

devcon.exe 随 WDK 提供 (Windows Kits\10\Tools\<版本>\x64\devcon.exe),
也可从 Microsoft 官方文档下载。安装 WDK 后重新运行本脚本即可自动创建。
"@
    }
}

Write-Host ''
Write-Host '安装流程结束。'
Write-Host '可运行以下命令检查设备状态:'
Write-Host "  Get-PnpDevice -InstanceId '$DeviceInstanceId'"
Write-Host '如刚启用测试签名, 请先重启系统。'
