# Beam Windows 虚拟显示器驱动

本目录包含 Beam 在 Windows 主机端的虚拟显示器驱动（IddCx / Indirect Display Driver）
与配套安装、卸载、校验脚本。驱动通过 IddCx 向系统暴露一个无物理显示器的显示适配器，
并支持注入 EDID 与自定义显示模式，供 Beam 在无显示器 / 无头（headless）场景下抓屏与串流。

- 许可证：`MIT OR Apache-2.0`（所有源码与脚本首行均带 SPDX 标识）
- 支持系统：Windows 10 1903+、Windows 11（x64）
- 可选组件：ViGEmBus 虚拟手柄驱动（独立安装，不随本驱动打包）

## 目录结构

```text
drivers/
├── README.md
├── iddcx/
│   ├── BeamVirtualDisplay.inf      # 驱动安装信息文件（ROOT 枚举 + WUDF/IddCx）
│   ├── BeamVddIoctl.h              # 设备接口 GUID 与 IOCTL 契约
│   ├── CMakeLists.txt              # WDK / MSVC UMDF 2 构建配置
│   ├── Driver.cpp                  # DriverEntry / EvtDeviceAdd / IddCx 回调与 IOCTL 分发
│   ├── Driver.h                    # 驱动与设备上下文声明
│   ├── EdidBuilder.cpp             # 256 字节 EDID 1.4 + CEA-861 构造与校验
│   └── EdidBuilder.h               # EDID 档位与构造器声明
└── scripts/
    ├── install-driver.ps1          # 安装驱动包、创建 ROOT 设备节点
    ├── uninstall-driver.ps1        # 移除设备实例与 OEM 驱动包
    ├── install-vigem.ps1           # 可选：检测/静默安装 ViGEmBus
    └── verify_driver_artifacts.py  # 无依赖的产物自动化校验
```

## 架构简述

1. `DriverEntry` 注册 `EvtDeviceAdd` / `EvtDriverDeviceAdd`，由 WUDFRd 承载 UMDF 驱动。
2. `EvtDeviceAdd` 创建设备接口 `GUID_DEVINTERFACE_BEAM_VDD`，并通过
   `IddCxAdapterInitAsync` 初始化 IddCx 适配器。
3. 适配器就绪后按当前档位构造 EDID，调用 `IddCxMonitorCreate` 创建显示器，
   再通过 `IddCxSwapChainReleaseAndAcquireBuffer` 参与交换链帧的获取与归还。
4. `Driver.cpp` 内的默认 IOCTL 队列处理来自用户态 Beam 服务的动态增删监视器、模式表下发与状态查询。
5. INF 以 `ROOT\BeamVirtualDisplay` 作为硬件 ID，由 `pnputil` / `devcon` 创建根枚举设备。

## IOCTL 接口

设备接口 GUID（`GUID_DEVINTERFACE_BEAM_VDD`）与 IOCTL 定义以 `iddcx/BeamVddIoctl.h` 为准；下表列出契约范围。
所有 IOCTL 使用 `METHOD_BUFFERED`，调用方需以 `FILE_ANY_ACCESS` 打开设备接口。

| IOCTL | 方向 | 功能 | 主要输入 / 输出 |
|---|---|---|---|
| `IOCTL_BEAM_VDD_ADD_MONITOR` (`0x800`) | 写 | 新增一个虚拟显示器（支持最多 `BEAM_VDD_MAX_MONITORS=4` 路） | 输入 `BEAM_VDD_ADD_MONITOR_IN`（16 B） |
| `IOCTL_BEAM_VDD_REMOVE_MONITOR` (`0x801`) | 写 | 移除指定 `monitorId` 的虚拟显示器并触发离岗 | 输入 `BEAM_VDD_REMOVE_MONITOR_IN`（4 B） |
| `IOCTL_BEAM_VDD_SET_MODES` (`0x802`) | 写 | 为指定虚拟显示器更新支持模式表（最多 16 档） | 输入 `BEAM_VDD_SET_MODES_IN`（200 B） |
| `IOCTL_BEAM_VDD_GET_STATUS` (`0x803`) | 读 | 查询驱动版本、当前活动显示器掩码与各路当前模式 | 输出 `BEAM_VDD_STATUS_OUT`（64 B） |

约定：

- 结构体采用 `#pragma pack(push, 1)` 定长布局并附带 `static_assert(sizeof(...))`，显式使用固定宽度类型（`uint32_t`）；
- 输入缓冲区长度不符时返回 `STATUS_INVALID_PARAMETER`；
- 未初始化或已销毁的交换链返回 `STATUS_DEVICE_NOT_READY`；
- 用户态必须检查 `DeviceIoControl` 的返回长度，不依赖未初始化字段。

### EDID 档位

`EdidBuilder.cpp` 生成 256 字节 EDID：前 128 字节为 EDID 1.4 base block，
后 128 字节为 CEA-861 extension block，两块校验和均满足 `sum(block) % 256 == 0`。
DTD 像素时钟、活动宽高与消隐区均按 VESA 规则编码。

| 档位 | 分辨率 | 刷新率 | 像素时钟（约） |
|---|---|---|---|
| FHD60 | 1920×1080 | 60 Hz | 148.5 MHz |
| UHD60 | 3840×2160 | 60 Hz | 594.0 MHz |
| QHD165 | 2560×1440 | 165 Hz | 643.7 MHz |
| FHD200 | 1920×1080 | 200 Hz | 465.9 MHz |

## 构建（WDK + CMake）

### 依赖

- Visual Studio 2022（含 C++ 桌面开发工作负载）
- Windows SDK 10.0.22621 或更新
- Windows Driver Kit（WDK）10.0.22621 或更新，需与 SDK 版本匹配
- CMake 3.25+
- Python 3.9+（仅校验脚本需要）

### 步骤

```powershell
# 1. 在 “x64 Native Tools Command Prompt for VS 2022” 中配置
cmake -S drivers/iddcx -B build/drivers -G "Visual Studio 17 2022" -A x64

# 2. 编译 Release
cmake --build build/drivers --config Release

# 3. 生成驱动目录文件（Inf2Cat）
Inf2Cat /driver:build/drivers/Release /os:10_X64,10_GE_X64 /verbose

# 4. 签名（测试证书示例见下一节）
signtool sign /fd SHA256 /s My /sha1 <证书指纹> build/drivers/Release/BeamVirtualDisplay.cat
```

若 `CMakeLists.txt` 已将 WDK 的 `Wdk.props` / `Wdk.targets` 注入目标，则第 2 步会直接产出
`BeamVirtualDisplay.sys`、`BeamVirtualDisplay.inf` 与 `BeamVirtualDisplay.cat`。若仓库同时
提供了 `.vcxproj`，也可以直接用 MSBuild 构建：

```powershell
msbuild drivers/iddcx/BeamVirtualDisplay.vcxproj /p:Configuration=Release /p:Platform=x64
```

构建产物必须保持同名同目录：`BeamVirtualDisplay.inf` 与 `.sys`、`.cat` 放在一起，
否则 `pnputil /add-driver` 会因找不到依赖文件而失败。

## 签名

### 测试签名（开发 / 内测）

1. 启用测试签名并重启：

   ```powershell
   bcdedit /set testsigning on
   ```

2. 创建自签代码签名证书并信任（脚本 `-TestSign` 会自动完成）：

   ```powershell
   .\drivers\scripts\install-driver.ps1 -TestSign
   ```

   脚本会在 `Cert:\LocalMachine\My` 创建或复用
   `CN=Beam Virtual Display Test` 证书，并导入
   `Cert:\LocalMachine\Root` 与 `Cert:\LocalMachine\TrustedPublisher`。

3. 用该证书签名 `.cat` 后再安装。启用测试签名后桌面右下角会出现水印，正式分发前必须关闭。

### 正式签名（WHQL / Attestation）

1. 申请 EV 代码签名证书，并在 Microsoft Partner Center 完成硬件开发者账号注册。
2. 使用 HLK（Hardware Lab Kit）在目标 Windows 版本上跑完驱动测试，生成 `.hlkx` 包。
3. 在 Partner Center 提交 HLK 结果，走 Attestation 或 WHQL 签名，获得微软签名的 `.cat`。
4. 用 EV 证书对提交包和最终 `.cat` 做 SHA-256 时间戳签名，再用
   `signtool verify /pa /v` 验证。
5. 发布包只包含微软签名后的 `.cat`，不要分发测试证书或测试签名版本。

## 脚本用法

所有脚本均以管理员身份运行。三个 PowerShell 脚本都声明了
`[CmdletBinding(SupportsShouldProcess = $true)]`，因此天然支持 `-WhatIf` / `-Confirm`，
无需也不会重复手写 `param([switch]$WhatIf)`。

### 安装驱动

```powershell
# 预览将执行的操作
.\drivers\scripts\install-driver.ps1 -WhatIf

# 使用默认 INF（..\iddcx\BeamVirtualDisplay.inf）
.\drivers\scripts\install-driver.ps1

# 指定 INF 并准备测试证书
.\drivers\scripts\install-driver.ps1 -InfPath .\build\drivers\Release\BeamVirtualDisplay.inf -TestSign
```

脚本会依次检查管理员权限与 INF 是否存在、按需准备测试证书、执行
`pnputil /add-driver <inf> /install`，并在 `ROOT\BeamVirtualDisplay` 设备节点不存在时
调用 `devcon install` 创建（未找到 `devcon.exe` 会给出明确的手工命令）。重复运行是幂等的。

### 卸载驱动

```powershell
.\drivers\scripts\uninstall-driver.ps1 -WhatIf
.\drivers\scripts\uninstall-driver.ps1
```

脚本通过 `Get-PnpDevice` 查找 `ROOT\BEAMVIRTUALDISPLAY*` 设备实例并执行
`pnputil /remove-device`，再从 `pnputil /enum-drivers` 的输出块中定位
`BeamVirtualDisplay.inf` 对应的 `oemNN.inf`，执行
`pnputil /delete-driver <oemNN.inf> /uninstall /force`。解析按驱动块进行，
不依赖 `pnputil` 的本地化字段名。

### 安装 ViGEmBus（可选）

```powershell
# 仅检测并打印官方下载与校验指引
.\drivers\scripts\install-vigem.ps1

# 已下载官方安装包后静默安装
.\drivers\scripts\install-vigem.ps1 -InstallerPath .\ViGEmBus_Setup_x64.exe -WhatIf
.\drivers\scripts\install-vigem.ps1 -InstallerPath .\ViGEmBus_Setup_x64.exe
```

脚本先通过 `Get-Service ViGEmBus` 与 `pnputil /enum-drivers` 检测，已安装则幂等退出；
安装前会用 `Get-AuthenticodeSignature` 检查签名并在无效时给出警告。官方发布页：
<https://github.com/nefarius/ViGEmBus/releases>。下载后请自行比对 SHA-256 与发布页值，
并确认签名者为 Nefarius Software Solutions e.U.。

## 自动化校验

`verify_driver_artifacts.py` 仅依赖 Python 标准库，覆盖产物完整性、SPDX 头、IOCTL 符号、
IddCx 回调、4 个档位的 256 字节 EDID（含两块校验和与 DTD 解码）、INF 节区/关键值，
以及调用 `pwsh` 的 PowerShell AST Parser 对 3 个脚本做零语法错误检查。

```powershell
python drivers/scripts/verify_driver_artifacts.py
```

预期结尾输出：

```text
----------------------------------------------------------------------
Ran 9 tests in ...s

OK
```

任一产物缺失、SPDX 头缺失、EDID 校验和/尺寸不匹配、INF 节区缺失或脚本语法错误都会
以非零退出码失败，可直接接入 CI。仅做语法检查时可单独运行：

```powershell
pwsh -NoProfile -Command "& { $e = $null; $t = $null; [System.Management.Automation.Language.Parser]::ParseFile('drivers/scripts/install-driver.ps1', [ref]$t, [ref]$e) | Out-Null; $e.Count }"
```

## 故障排查

| 现象 | 处理 |
|---|---|
| 设备管理器显示黄色感叹号，错误 52 | 测试签名未启用或 `.cat` 未签名；执行 `bcdedit /set testsigning on` 并重启 |
| `pnputil` 报 “找不到所需的文件” | `.inf`、`.sys`、`.cat` 未放在同一目录 |
| 设备节点创建失败 | 安装 WDK 后重试，或手工执行 `devcon install <inf> "ROOT\BeamVirtualDisplay"` |
| 卸载后设备仍在 | 先在设备管理器开启“显示隐藏的设备”再卸载，或重启后重试 |
| ViGEmBus 安装后服务未出现 | 重启系统；确认安装包为官方 x64 版本 |

## 安全与许可

- 测试证书仅用于本地开发，禁止分发私钥或把测试证书装入生产镜像。
- 正式发布必须使用微软 WHQL/Attestation 签名的驱动包。
- 代码为净室实现，自有代码采用 `MIT OR Apache-2.0`；不复制或改写任何 GPL 项目代码。
