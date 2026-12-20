#Requires -Version 5.1
<#
.SYNOPSIS
    日常 1 秒热重启「星光输入法 · 汽水晴空」后台服务（无需动系统 DLL，无需管理员权限）
.DESCRIPTION
    默认优先复用当前已安装的 C:\Program Files\Starlight\starlight-ime.exe；
    仅当已安装版本不存在时回退到 target\release\starlight-ime.exe。
    传入 -Dev 时强制启动开发版 target\release\starlight-ime.exe，避免双版本漂移。
    注意：协议版本（PROTO_VERSION）升级时需同步运行 install_tsf.ps1 更新系统 DLL，
    否则旧 DLL 与新 Server 版本不匹配会立即断开连接并直通输入。
.PARAMETER Dev
    强制使用仓库内的开发版构建 target\release\starlight-ime.exe
#>
param(
    [switch]$Dev
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$DevExe = Join-Path $Root "target\release\starlight-ime.exe"
$InstalledExe = "C:\Program Files\Starlight\starlight-ime.exe"

if ($Dev) {
    if (-not (Test-Path -LiteralPath $DevExe)) {
        Write-Host "[错误] -Dev 模式未找到开发版：$DevExe" -ForegroundColor Red
        exit 1
    }
    $exe = $DevExe
    $modeLabel = "开发版 (-Dev)"
} elseif (Test-Path -LiteralPath $InstalledExe) {
    $exe = $InstalledExe
    $modeLabel = "已安装版（默认优先）"
} elseif (Test-Path -LiteralPath $DevExe) {
    $exe = $DevExe
    $modeLabel = "已安装版不存在，回退开发版"
} else {
    Write-Host "[错误] 未找到 starlight-ime.exe（已检查：$InstalledExe、$DevExe）" -ForegroundColor Red
    exit 1
}

Write-Host "[启动] 版本来源：$modeLabel" -ForegroundColor Cyan
Write-Host "[启动] 可执行文件：$exe" -ForegroundColor Cyan
$proc = Start-Process -FilePath $exe -ArgumentList "--server", "--replace" -PassThru
Start-Sleep -Milliseconds 400
$proc.Refresh()
if ($proc.HasExited) {
    Write-Host "[警告] starlight-ime 启动后已退出（退出码：$($proc.ExitCode)），热重启失败！" -ForegroundColor Red
    exit 1
}
Write-Host "[完成] 已热重启星光输入法后台服务：$exe" -ForegroundColor Green

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public class StarlightProbeResult {
    public bool Connected;
    public string Error;
    public double LatencyMs;
    public int ServerPid;
    public bool AsciiMode;
    public bool EnPunctMode;
    public bool HasBuildId;
    public ulong BuildId;
    public int FrameLen;
}

public static class StarlightPipeProbe {
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CancelIoEx(IntPtr hFile, IntPtr lpOverlapped);

    public static StarlightProbeResult Hello(string pipeName, int connectTimeoutMs, int readTimeoutMs) {
        StarlightProbeResult res = new StarlightProbeResult();
        NamedPipeClientStream pipe = null;
        try {
            pipe = new NamedPipeClientStream(".", pipeName, PipeDirection.InOut, PipeOptions.Asynchronous);
            pipe.Connect(connectTimeoutMs);
            try { pipe.ReadMode = PipeTransmissionMode.Message; } catch (Exception) { }

            // 最小 Hello 请求帧（PROTO_VERSION = 2）：34 字节
            uint reqSeq = 1;
            byte[] frame = new byte[34];
            Array.Copy(BitConverter.GetBytes((uint)34), 0, frame, 0, 4);
            frame[4] = 0x01;
            frame[5] = 0x00;
            frame[6] = 2;
            frame[7] = 0;
            Array.Copy(BitConverter.GetBytes(reqSeq), 0, frame, 8, 4);
            Array.Copy(BitConverter.GetBytes((uint)Process.GetCurrentProcess().Id), 0, frame, 16, 4);
            frame[20] = 64;
            frame[21] = 0;

            byte[] buf = new byte[1024];
            int nread = 0;
            Stopwatch sw = Stopwatch.StartNew();
            pipe.Write(frame, 0, frame.Length);
            pipe.Flush();

            IAsyncResult ar = pipe.BeginRead(buf, 0, buf.Length, null, null);
            bool completed = ar.AsyncWaitHandle.WaitOne(readTimeoutMs);
            if (!completed) {
                sw.Stop();
                try {
                    if (pipe != null && pipe.SafePipeHandle != null) {
                        CancelIoEx(pipe.SafePipeHandle.DangerousGetHandle(), IntPtr.Zero);
                    }
                } catch (Exception) { }
                try { if (pipe != null) pipe.Dispose(); } catch (Exception) { }
                try {
                    pipe.EndRead(ar);
                } catch (OperationCanceledException) {
                } catch (ObjectDisposedException) {
                } catch (IOException) {
                } catch (Exception) {
                }
                res.Error = "等待 Hello 回包超时（" + readTimeoutMs + "ms），已取消挂起的异步读取";
                return res;
            }
            try {
                nread = pipe.EndRead(ar);
            } catch (Exception ex) {
                sw.Stop();
                res.Error = "读取 Hello 回包失败: " + ex.Message;
                return res;
            }
            sw.Stop();

            if (!pipe.IsMessageComplete) {
                res.Error = "Hello 回包不是完整消息（IsMessageComplete=false），管道消息可能被截断";
                return res;
            }
            if (nread < 21) {
                res.Error = "Hello 回包过短（" + nread + " 字节），至少需要 21 字节帧头与状态字段";
                return res;
            }
            uint hdrLen = BitConverter.ToUInt32(buf, 0);
            byte kind = buf[4];
            byte flags = buf[5];
            ushort ver = BitConverter.ToUInt16(buf, 6);
            uint seq = BitConverter.ToUInt32(buf, 8);
            if (kind != 0x01 || flags != 0x01 || ver != 2) {
                res.Error = string.Format("回包头非法: kind=0x{0:X2} flags=0x{1:X2} ver={2}", kind, flags, ver);
                return res;
            }
            if (seq != reqSeq) {
                res.Error = string.Format("回包 seq 不匹配: 期望 {0}，实际 {1}", reqSeq, seq);
                return res;
            }
            if (hdrLen != (uint)nread) {
                res.Error = string.Format("回包帧长度不一致: hdrLen={0}，实际读取 nread={1}", hdrLen, nread);
                return res;
            }
            res.ServerPid = (int)BitConverter.ToUInt32(buf, 16);
            res.AsciiMode = buf[20] != 0;
            res.EnPunctMode = nread >= 22 && buf[21] != 0;
            int frameLen = (int)hdrLen;
            res.FrameLen = frameLen;
            if (frameLen >= 30) {
                res.BuildId = BitConverter.ToUInt64(buf, frameLen - 8);
                res.HasBuildId = true;
            }
            res.LatencyMs = sw.Elapsed.TotalMilliseconds;
            res.Connected = true;
            return res;
        } catch (Exception ex) {
            res.Error = ex.Message;
            return res;
        } finally {
            if (pipe != null) {
                try { pipe.Dispose(); } catch (Exception) { }
            }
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

public static class StarlightRestartOldDllScanner {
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

function Test-StarlightServerReady {
    param(
        [Parameter(Mandatory = $true)][string]$PipeName,
        [Parameter(Mandatory = $true)][int]$ExpectedPid,
        [int]$ConnectTimeoutMs = 1000,
        [int]$ReadTimeoutMs = 1000,
        [int]$MaxPidRetries = 5,
        [int]$PidRetryDelayMs = 300
    )
    $probe = $null
    for ($attempt = 0; $attempt -le $MaxPidRetries; $attempt++) {
        $probe = [StarlightPipeProbe]::Hello($PipeName, $ConnectTimeoutMs, $ReadTimeoutMs)
        if ($null -eq $probe) {
            return [pscustomobject]@{ Ok = $false; Probe = $null; Error = "探活函数未返回结果" }
        }
        if (-not $probe.Connected) {
            return [pscustomobject]@{ Ok = $false; Probe = $probe; Error = ("管道严格核验失败：" + $probe.Error) }
        }
        if ($probe.ServerPid -eq $ExpectedPid) {
            return [pscustomobject]@{ Ok = $true; Probe = $probe; Error = $null }
        }
        if ($attempt -ge $MaxPidRetries) {
            break
        }
        if (-not (Get-Process -Id $ExpectedPid -ErrorAction SilentlyContinue)) {
            return [pscustomobject]@{
                Ok = $false
                Probe = $probe
                Error = ("管道响应来自旧进程 PID={0}，而新服务进程 PID={1} 已退出" -f $probe.ServerPid, $ExpectedPid)
            }
        }
        Start-Sleep -Milliseconds $PidRetryDelayMs
    }
    return [pscustomobject]@{
        Ok = $false
        Probe = $probe
        Error = ("管道响应来自旧进程 PID={0}，退避重试 {1} 次（约 {2} ms）后仍未切换到新服务进程 PID={3}，旧服务可能尚未退出" -f $probe.ServerPid, $MaxPidRetries, ($MaxPidRetries * $PidRetryDelayMs), $ExpectedPid)
    }
}

# 通过当前用户的命名管道实测 Hello 握手（PROTO_VERSION = 2）
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$sessionId = (Get-Process -Id $PID).SessionId
$pipeName = "starlight-ime.$sid.$sessionId"
Write-Host "[验证] 探测命名管道：\\.\pipe\$pipeName" -ForegroundColor Cyan
$probeOutcome = Test-StarlightServerReady -PipeName $pipeName -ExpectedPid $proc.Id
if (-not $probeOutcome.Ok) {
    Write-Host ("[失败] {0}" -f $probeOutcome.Error) -ForegroundColor Red
    Write-Host "[失败] 管道探活核验未通过，热重启失败。" -ForegroundColor Red
    exit 1
}
$probe = $probeOutcome.Probe
if ($probe.HasBuildId) {
    $buildText = "0x{0:X16} ({0})" -f $probe.BuildId
} else {
    $buildText = "未提供（回包 $($probe.FrameLen) 字节，不足 30 字节）"
}
Write-Host ("[验证] 管道连通成功：响应延迟 {0:F1} ms，server_pid={1}（与本次启动 PID 一致），build_id={2}，ascii={3}，en_punct={4}" -f `
    $probe.LatencyMs, $probe.ServerPid, $buildText, $probe.AsciiMode, $probe.EnPunctMode) -ForegroundColor Green

# 顺带扫描仍映射旧版 starlight_tsf*.old 的宿主进程
$scan = [StarlightRestartOldDllScanner]::FindMappedOldDlls()
if ($null -eq $scan -or -not $scan.EnumOk) {
    $reason = "扫描器未返回结果"
    if ($null -ne $scan -and $scan.Error) { $reason = $scan.Error }
    Write-Host ("[检查失败] 无法扫描旧版 DLL 映射：{0}。不能确认是否存在残留，请手动排查。" -f $reason) -ForegroundColor Red
    exit 0
}
$staleEntries = @($scan.Matches)
if ($staleEntries.Count -gt 0) {
    Write-Host "[提示] 以下宿主进程仍加载旧版 DLL，请重启这些应用（或注销重登）才能生效：" -ForegroundColor Yellow
    foreach ($entry in $staleEntries) {
        Write-Host "  - $entry" -ForegroundColor Yellow
    }
    Write-Host ("[检查] 共发现 {0} 处旧版 DLL 残留映射（已完整检查 {1} 个进程，{2} 个受保护/高权限进程无权检查，{3} 个进程未完整扫描）。" -f $staleEntries.Count, $scan.ScannedCount, $scan.AccessDeniedCount, $scan.IncompleteCount) -ForegroundColor Yellow
} elseif (($scan.AccessDeniedCount -gt 0) -or ($scan.IncompleteCount -gt 0)) {
    $limitedCount = [int]$scan.AccessDeniedCount + [int]$scan.IncompleteCount
    Write-Host ("[警告] 在已完整检查的 {0} 个进程中未发现旧 DLL（另有 {1} 个受限/未完整扫描进程：无权检查 {2} 个、未完整扫描 {3} 个），无法完全排除残留。" -f $scan.ScannedCount, $limitedCount, $scan.AccessDeniedCount, $scan.IncompleteCount) -ForegroundColor Yellow
} else {
    Write-Host ("[检查] 已完整检查全部 {0} 个进程，确认未发现仍映射 starlight_tsf*.old 旧版 DLL 的宿主进程。" -f $scan.ScannedCount) -ForegroundColor Green
}
exit 0
