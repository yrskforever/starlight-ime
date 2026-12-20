#Requires -Version 5.1
<#
.SYNOPSIS
    一键安装「星光输入法 · 汽水晴空」Windows TSF 系统输入法（x64）
.PARAMETER NoStart
    安装完成后不启动后台服务（仅注册语言栏）
.PARAMETER AdminStageOnly
    内部参数：仅执行机器级安装阶段（复制文件、赋权、regsvr32 注册），不执行用户态启用与服务启动
#>
param(
    [switch]$NoStart,
    [switch]$AdminStageOnly
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$RelDir = Join-Path $Root "target\release"
$DllSrc = Join-Path $RelDir "starlight_tsf.dll"
$ExeSrc = Join-Path $RelDir "starlight-ime.exe"

$InstallRoot = "C:\Program Files\Starlight"
$InstallX64 = Join-Path $InstallRoot "x64"
$DllDst = Join-Path $InstallX64 "starlight_tsf.dll"
$ExeDst = Join-Path $InstallRoot "starlight-ime.exe"
$TipId = "0804:{8B4F2C10-5E9A-4D73-9C41-7A2E6F8D3B19}{9C6A3D21-6F0B-4E84-AD52-8B3F709E4C2A}"

if (-not (Test-Path -LiteralPath $DllSrc) -or -not (Test-Path -LiteralPath $ExeSrc)) {
    Write-Host "[错误] 未找到编译产物，请先在项目根目录运行: cargo build --workspace --release" -ForegroundColor Red
    exit 1
}

# 安装前产物一致性检查：DLL 与 EXE 修改时间相差超过 10 分钟时给出醒目警告
$dllTime = (Get-Item -LiteralPath $DllSrc).LastWriteTime
$exeTime = (Get-Item -LiteralPath $ExeSrc).LastWriteTime
$diffMin = [Math]::Abs(($dllTime - $exeTime).TotalMinutes)
if ($diffMin -gt 10) {
    Write-Host ""
    Write-Host "========================================================================" -ForegroundColor Yellow
    Write-Host ("[警告] 编译产物时间不一致：starlight_tsf.dll ({0:yyyy-MM-dd HH:mm:ss}) 与 starlight-ime.exe ({1:yyyy-MM-dd HH:mm:ss}) 相差 {2:F1} 分钟（超过 10 分钟）！" -f $dllTime, $exeTime, $diffMin) -ForegroundColor Yellow
    Write-Host "[警告] 两个产物可能不是同一次构建，请先运行: cargo build --workspace --release" -ForegroundColor Yellow
    Write-Host "========================================================================" -ForegroundColor Yellow
    Write-Host ""
}

$script:StarlightTypesLoaded = $false

function Initialize-StarlightTypes {
    if ($script:StarlightTypesLoaded) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Text;

public static class StarlightInputTip {
    [DllImport("input.dll", CharSet = CharSet.Unicode)]
    public static extern bool InstallLayoutOrTip(string psz, uint dwFlags);
}

public static class StarlightPipeHelper {
    [DllImport("kernel32.dll")]
    private static extern uint GetCurrentProcessId();

    public static bool SendShutdown(string pipeName, int timeoutMs) {
        try {
            using (NamedPipeClientStream pipe = new NamedPipeClientStream(".", pipeName, PipeDirection.InOut, PipeOptions.None)) {
                pipe.Connect(timeoutMs);
                byte[] frame = new byte[16];
                frame[0] = 16;
                frame[4] = 0x02;
                frame[6] = 2;
                frame[8] = 1;
                pipe.Write(frame, 0, frame.Length);
                pipe.Flush();
            }
            return true;
        } catch (Exception) {
            return false;
        }
    }
}

public class StarlightOldDllScanResult {
    public bool EnumOk;
    public string Error;
    public string[] Matches;
    public int ScannedCount;
    public int AccessDeniedCount;
    public int IncompleteCount;

    public StarlightOldDllScanResult() {
        this.EnumOk = false;
        this.Error = null;
        this.Matches = new string[0];
        this.ScannedCount = 0;
        this.AccessDeniedCount = 0;
        this.IncompleteCount = 0;
    }
}

public static class StarlightOldDllScanner {
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool K32EnumProcesses(uint[] lpidProcess, uint cb, out uint lpcbNeeded);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool K32EnumProcessModulesEx(IntPtr hProcess, IntPtr[] lphModule, uint cb, out uint lpcbNeeded, uint dwFilterFlag);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool K32EnumProcessModules(IntPtr hProcess, IntPtr[] lphModule, uint cb, out uint lpcbNeeded);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern uint K32GetMappedFileNameW(IntPtr hProcess, IntPtr lpv, StringBuilder lpFilename, uint nSize);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern uint K32GetModuleBaseNameW(IntPtr hProcess, IntPtr hModule, StringBuilder lpBaseName, uint nSize);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr OpenProcess(uint dwDesiredAccess, bool bInheritHandle, uint dwProcessId);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr hObject);

    public static StarlightOldDllScanResult FindMappedOldDlls() {
        StarlightOldDllScanResult res = new StarlightOldDllScanResult();
        List<string> hits = new List<string>();
        try {
            uint[] pids = null;
            uint needed = 0;
            int bufBytes = 4096 * sizeof(uint);
            while (true) {
                pids = new uint[bufBytes / sizeof(uint)];
                needed = 0;
                if (!K32EnumProcesses(pids, (uint)(pids.Length * sizeof(uint)), out needed)) {
                    res.EnumOk = false;
                    res.Error = "K32EnumProcesses 调用失败，Win32Error=" + Marshal.GetLastWin32Error();
                    res.Matches = hits.ToArray();
                    return res;
                }
                if (needed >= (uint)(pids.Length * sizeof(uint)) && bufBytes < 65536) {
                    bufBytes *= 2;
                    if (bufBytes > 65536) bufBytes = 65536;
                    continue;
                }
                break;
            }
            if (needed >= (uint)(pids.Length * sizeof(uint))) {
                res.IncompleteCount++;
            }
            uint count = needed / (uint)sizeof(uint);
            if (count > (uint)pids.Length) count = (uint)pids.Length;
            for (uint i = 0; i < count; i++) {
                uint pid = pids[i];
                if (pid == 0) continue;
                IntPtr h = OpenProcess(0x0410, false, pid);
                if (h == IntPtr.Zero) {
                    if (Marshal.GetLastWin32Error() == 5) {
                        res.AccessDeniedCount++;
                    } else {
                        res.IncompleteCount++;
                    }
                    continue;
                }
                try {
                    IntPtr[] mods = new IntPtr[256];
                    uint modNeeded = 0;
                    bool ok = false;
                    int modErr = 0;
                    for (int attempt = 0; attempt < 4; attempt++) {
                        modNeeded = 0;
                        ok = K32EnumProcessModulesEx(h, mods, (uint)(mods.Length * IntPtr.Size), out modNeeded, 0x03);
                        modErr = ok ? 0 : Marshal.GetLastWin32Error();
                        uint capBytes = (uint)(mods.Length * IntPtr.Size);
                        if (modNeeded > capBytes) {
                            int newCap = (int)(modNeeded / (uint)IntPtr.Size);
                            if (newCap <= mods.Length) break;
                            if (newCap > 65536) newCap = 65536;
                            mods = new IntPtr[newCap];
                            continue;
                        }
                        break;
                    }
                    if (!ok) {
                        if (modErr == 5) {
                            res.AccessDeniedCount++;
                        } else {
                            res.IncompleteCount++;
                        }
                        continue;
                    }
                    bool procIncomplete = modNeeded > (uint)(mods.Length * IntPtr.Size);
                    int modCount = (int)(modNeeded / (uint)IntPtr.Size);
                    if (modCount > mods.Length) modCount = mods.Length;
                    string procName = null;
                    try {
                        procName = Process.GetProcessById((int)pid).ProcessName;
                    } catch (Exception) {
                        procName = null;
                    }
                    if (string.IsNullOrEmpty(procName)) {
                        if (modCount > 0) {
                            StringBuilder nb = new StringBuilder(260);
                            if (K32GetModuleBaseNameW(h, mods[0], nb, (uint)nb.Capacity) > 0) {
                                procName = nb.ToString();
                            }
                        }
                        if (string.IsNullOrEmpty(procName)) {
                            procName = "pid_" + pid;
                        }
                    }
                    HashSet<string> seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                    for (int m = 0; m < modCount; m++) {
                        StringBuilder sb = new StringBuilder(2048);
                        uint n = K32GetMappedFileNameW(h, mods[m], sb, (uint)sb.Capacity);
                        if (n == 0) {
                            procIncomplete = true;
                            continue;
                        }
                        string path = sb.ToString();
                        string baseName = Path.GetFileName(path);
                        if (baseName.StartsWith("starlight_tsf", StringComparison.OrdinalIgnoreCase) &&
                            baseName.EndsWith(".old", StringComparison.OrdinalIgnoreCase)) {
                            if (seen.Add(path)) {
                                hits.Add(string.Format("{0} (PID={1}) 映射文件: {2}", procName, pid, path));
                            }
                        }
                    }
                    if (procIncomplete) {
                        res.IncompleteCount++;
                    } else {
                        res.ScannedCount++;
                    }
                } catch (Exception) {
                    res.IncompleteCount++;
                } finally {
                    CloseHandle(h);
                }
            }
        } catch (Exception ex) {
            res.EnumOk = false;
            res.Error = "旧版 DLL 扫描异常: " + ex.GetType().Name + ": " + ex.Message;
            res.Matches = hits.ToArray();
            return res;
        }
        res.EnumOk = true;
        res.Matches = hits.ToArray();
        return res;
    }
}
'@
    $script:StarlightTypesLoaded = $true
}

function Get-StarlightPipeName {
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $sessionId = (Get-Process -Id $PID).SessionId
    return "starlight-ime.$sid.$sessionId"
}

function Stop-InstalledService {
    $currentSessionId = [int](Get-Process -Id $PID).SessionId
    $allTargets = @(Get-CimInstance Win32_Process -Filter "Name = 'starlight-ime.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.ExecutablePath -and ($_.ExecutablePath.TrimEnd('\') -ieq $ExeDst.TrimEnd('\')) })
    $targets = @($allTargets | Where-Object { [int]$_.SessionId -eq $currentSessionId })
    $otherSessionTargets = @($allTargets | Where-Object { [int]$_.SessionId -ne $currentSessionId })
    if ($otherSessionTargets.Count -gt 0) {
        $otherDesc = @($otherSessionTargets | ForEach-Object { "PID={0} (SessionId={1})" -f $_.ProcessId, $_.SessionId }) -join ", "
        Write-Host ("[警告] 检测到其他用户会话中也有已安装服务进程：{0}。为避免影响其他会话，不跨会话强杀，请在对应会话中退出或注销。" -f $otherDesc) -ForegroundColor Yellow
    }
    if ($targets.Count -eq 0) {
        Write-Host ("[管理员] 当前 Session（{0}）未发现正在运行的目标服务进程，跳过停止步骤。" -f $currentSessionId) -ForegroundColor Cyan
        return
    }
    $pidList = @($targets | ForEach-Object { [int]$_.ProcessId })
    Write-Host ("[管理员] 正在停止当前 Session（{0}）的已安装服务进程（PID: {1}），先尝试优雅退出..." -f $currentSessionId, ($pidList -join ", ")) -ForegroundColor Cyan
    try { Initialize-StarlightTypes } catch { }
    try {
        $pipeName = Get-StarlightPipeName
        [void][StarlightPipeHelper]::SendShutdown($pipeName, 500)
    } catch { }
    $deadline = (Get-Date).AddMilliseconds(2000)
    while ((Get-Date) -lt $deadline) {
        $alive = @($pidList | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
        if ($alive.Count -eq 0) { break }
        Start-Sleep -Milliseconds 100
    }
    $alive = @($pidList | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
    if ($alive.Count -gt 0) {
        Write-Host ("[管理员] 优雅退出超时，强制结束目标进程（PID: {0}）..." -f ($alive -join ", ")) -ForegroundColor Yellow
        foreach ($targetPid in $alive) {
            Stop-Process -Id $targetPid -Force -ErrorAction SilentlyContinue
        }
        Start-Sleep -Milliseconds 300
    }
    $remaining = @($pidList | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
    if ($remaining.Count -gt 0) {
        Write-Host ("[失败] 无法停止目标服务进程（PID: {0}），请先手动关闭后重试。" -f ($remaining -join ", ")) -ForegroundColor Red
        exit 1
    }
    Write-Host "[管理员] 目标服务进程已停止。" -ForegroundColor Green
}

function Invoke-AdminStage {
    Write-Host "[管理员] 开始机器级安装..." -ForegroundColor Cyan
    try {
        New-Item -ItemType Directory -Force -Path $InstallRoot, $InstallX64 -ErrorAction Stop | Out-Null
    } catch {
        Write-Host "[失败] 创建安装目录失败：$($_.Exception.Message)" -ForegroundColor Red
        exit 1
    }

    Stop-InstalledService

    # 仅清理未被占用的 .old 旧 DLL，被运行中进程锁定的 .old 继续忽略
    Get-ChildItem -LiteralPath $InstallX64 -Filter "*.old" -ErrorAction SilentlyContinue | ForEach-Object {
        $oldFile = $_
        try {
            Remove-Item -LiteralPath $oldFile.FullName -Force -ErrorAction Stop
        } catch {
            Write-Host ("[管理员] 跳过被占用的旧文件: {0}" -f $oldFile.Name) -ForegroundColor DarkYellow
        }
    }

    if (Test-Path -LiteralPath $DllDst) {
        $backupName = "starlight_tsf.{0:yyyyMMddHHmmss}.old" -f (Get-Date)
        try {
            Rename-Item -LiteralPath $DllDst -NewName $backupName -Force -ErrorAction Stop
        } catch {
            Write-Host "[失败] 备份旧版 DLL 失败：$($_.Exception.Message)" -ForegroundColor Red
            exit 1
        }
    }
    try {
        Copy-Item -LiteralPath $DllSrc -Destination $DllDst -Force -ErrorAction Stop
    } catch {
        Write-Host "[失败] 复制 starlight_tsf.dll 失败：$($_.Exception.Message)" -ForegroundColor Red
        exit 1
    }
    try {
        Copy-Item -LiteralPath $ExeSrc -Destination $ExeDst -Force -ErrorAction Stop
    } catch {
        Write-Host "[失败] 复制 starlight-ime.exe 失败：$($_.Exception.Message)" -ForegroundColor Red
        exit 1
    }

    # 赋予 ALL APPLICATION PACKAGES (UWP / Edge / 计算器) 读与执行权限
    & icacls.exe $InstallRoot /grant "*S-1-15-2-1:(OI)(CI)(RX)" /T /Q | Out-Null
    $icaclsExit = $LASTEXITCODE
    if ($icaclsExit -ne 0) {
        Write-Host "[失败] icacls 授予 AppContainer 读执行权限失败，ExitCode=$icaclsExit" -ForegroundColor Red
        exit $icaclsExit
    }

    $reg = Start-Process -FilePath "$env:SystemRoot\System32\regsvr32.exe" -ArgumentList "/s", "`"$DllDst`"" -PassThru -Wait
    if ($reg.ExitCode -ne 0) {
        Write-Host "[失败] regsvr32 注册失败，ExitCode=$($reg.ExitCode)" -ForegroundColor Red
        exit $reg.ExitCode
    }

    Write-Host "[管理员] TSF COM 注册成功：$DllDst" -ForegroundColor Green
}

function Invoke-UserStage {
    Initialize-StarlightTypes
    $ok = [StarlightInputTip]::InstallLayoutOrTip($TipId, 0)
    Write-Host "[用户态] 语言栏注册 InstallLayoutOrTip = $ok" -ForegroundColor Cyan
    if (-not $ok) {
        Write-Host "[错误] InstallLayoutOrTip 返回 False：当前用户语言栏注册失败，请稍后重试或注销重登后再试。" -ForegroundColor Red
        exit 1
    }

    if (-not $NoStart) {
        if (-not (Test-Path -LiteralPath $ExeDst)) {
            Write-Host "[错误] 未找到已安装的服务可执行文件：$ExeDst" -ForegroundColor Red
            exit 1
        }
        Start-Process -FilePath $ExeDst -ArgumentList "--server", "--replace"
        Write-Host "[完成] 已启动「星光输入法 · 汽水晴空」后台服务！现在按 Win+Space 即可切换打字~" -ForegroundColor Green
    } else {
        Write-Host "[提示] 已指定 -NoStart，跳过后台服务启动。" -ForegroundColor Cyan
    }
}

function Show-OldDllMappedReport {
    Initialize-StarlightTypes
    $scan = [StarlightOldDllScanner]::FindMappedOldDlls()
    if ($null -eq $scan -or -not $scan.EnumOk) {
        $reason = "扫描器未返回结果"
        if ($null -ne $scan -and $scan.Error) { $reason = $scan.Error }
        Write-Host ("[检查失败] 无法扫描旧版 DLL 映射：{0}。不能确认是否存在残留，请手动排查。" -f $reason) -ForegroundColor Red
        return
    }
    $entries = @($scan.Matches)
    if ($entries.Count -gt 0) {
        Write-Host ""
        Write-Host "[警告] 以下已打开应用仍加载旧版 DLL，需要重启这些应用（或注销重登）才能生效：" -ForegroundColor Yellow
        foreach ($entry in $entries) {
            Write-Host "  - $entry" -ForegroundColor Yellow
        }
        Write-Host ("[检查] 共发现 {0} 处旧版 DLL 残留映射（已完整检查 {1} 个进程，{2} 个受保护/高权限进程无权检查，{3} 个进程未完整扫描）。" -f $entries.Count, $scan.ScannedCount, $scan.AccessDeniedCount, $scan.IncompleteCount) -ForegroundColor Yellow
        Write-Host ""
        return
    }
    if (($scan.AccessDeniedCount -gt 0) -or ($scan.IncompleteCount -gt 0)) {
        $limitedCount = [int]$scan.AccessDeniedCount + [int]$scan.IncompleteCount
        Write-Host ("[警告] 在已完整检查的 {0} 个进程中未发现旧 DLL（另有 {1} 个受限/未完整扫描进程：无权检查 {2} 个、未完整扫描 {3} 个），无法完全排除残留。" -f $scan.ScannedCount, $limitedCount, $scan.AccessDeniedCount, $scan.IncompleteCount) -ForegroundColor Yellow
        return
    }
    Write-Host ("[检查] 已完整检查全部 {0} 个进程，确认未发现仍加载旧版 starlight_tsf*.old DLL 的运行中进程。" -f $scan.ScannedCount) -ForegroundColor Green
}

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)

if (-not $isAdmin) {
    Write-Host "[提示] 注册系统输入法需要管理员权限，正在请求 UAC 提权..." -ForegroundColor Yellow
    $argList = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -AdminStageOnly"
    try {
        $p = Start-Process powershell.exe -Verb RunAs -ArgumentList $argList -PassThru -Wait -ErrorAction Stop
    } catch {
        Write-Host "[失败] 无法请求管理员权限：$($_.Exception.Message)" -ForegroundColor Red
        exit 1
    }
    if ($null -eq $p -or $p.ExitCode -ne 0) {
        $code = if ($null -eq $p) { 1 } else { $p.ExitCode }
        Write-Host "[失败] 管理员安装步骤未完成（ExitCode=$code）" -ForegroundColor Red
        exit $code
    }
    if ($AdminStageOnly) {
        exit 0
    }
    # 回到当前普通用户会话启用语言栏条目并启动非提权 Server
    Invoke-UserStage
    Show-OldDllMappedReport
    exit 0
}

# 当前已经是管理员会话
if ($AdminStageOnly) {
    Invoke-AdminStage
    exit 0
}

Write-Host "[提示] 当前以管理员会话启动：机器级安装完成后将继续执行用户态语言栏注册与服务启动。" -ForegroundColor Yellow
Invoke-AdminStage
Write-Host "[提示] 当前以管理员会话启动：继续执行用户态语言栏注册与服务启动..." -ForegroundColor Yellow
Invoke-UserStage
Show-OldDllMappedReport
exit 0
