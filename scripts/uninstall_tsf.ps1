#Requires -Version 5.1
<#
.SYNOPSIS
    一键彻底卸载「星光输入法 · 汽水晴空」Windows TSF 系统输入法
#>
$ErrorActionPreference = "Continue"

$InstallRoot = "C:\Program Files\Starlight"
$DllDst = Join-Path $InstallRoot "x64\starlight_tsf.dll"
$InstallExe = Join-Path $InstallRoot "starlight-ime.exe"
$ClsidRegPath = "HKLM:\Software\Classes\CLSID\{8B4F2C10-5E9A-4D73-9C41-7A2E6F8D3B19}"

function Get-StarlightPipeName {
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $sessionId = (Get-Process -Id $PID).SessionId
    return "starlight-ime.$sid.$sessionId"
}

$script:UninstallPipeTypeLoaded = $false
function Initialize-UninstallPipeType {
    if ($script:UninstallPipeTypeLoaded) { return }
    Add-Type -TypeDefinition @'
using System;
using System.IO.Pipes;

public static class StarlightUninstallPipe {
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
'@
    $script:UninstallPipeTypeLoaded = $true
}

function Stop-InstalledService {
    $currentSessionId = [int](Get-Process -Id $PID).SessionId
    $allTargets = @()
    try {
        $allTargets = @(Get-CimInstance Win32_Process -Filter "Name = 'starlight-ime.exe'" -ErrorAction Stop |
            Where-Object { $_.ExecutablePath -and ($_.ExecutablePath.TrimEnd('\') -ieq $InstallExe.TrimEnd('\')) })
    } catch {
        Write-Host ("[警告] 无法枚举 starlight-ime.exe 进程：{0}。卸载收尾将再次核查残留。" -f $_.Exception.Message) -ForegroundColor Yellow
        return
    }
    $targets = @($allTargets | Where-Object { [int]$_.SessionId -eq $currentSessionId })
    $otherSessionTargets = @($allTargets | Where-Object { [int]$_.SessionId -ne $currentSessionId })
    if ($otherSessionTargets.Count -gt 0) {
        $otherDesc = @($otherSessionTargets | ForEach-Object { "PID={0} (SessionId={1})" -f $_.ProcessId, $_.SessionId }) -join ", "
        Write-Host ("[警告] 检测到其他用户会话中也有已安装服务进程：{0}。为避免影响其他会话，不跨会话强杀，请在对应会话中退出或注销。" -f $otherDesc) -ForegroundColor Yellow
    }
    if ($targets.Count -eq 0) {
        Write-Host ("[管理员] 当前 Session（{0}）未发现正在运行的已安装服务进程，跳过停止步骤。" -f $currentSessionId) -ForegroundColor Cyan
        return
    }
    $pidList = @($targets | ForEach-Object { [int]$_.ProcessId })
    Write-Host ("[管理员] 正在停止当前 Session（{0}）的已安装服务进程（PID: {1}），先发送优雅 Shutdown 帧（等待词库保存并自动退出）..." -f $currentSessionId, ($pidList -join ", ")) -ForegroundColor Cyan
    try { Initialize-UninstallPipeType } catch { }
    $shutdownSent = $false
    try {
        if ($script:UninstallPipeTypeLoaded) {
            $pipeName = Get-StarlightPipeName
            $shutdownSent = [StarlightUninstallPipe]::SendShutdown($pipeName, 500)
        }
    } catch { }
    if ($shutdownSent) {
        Write-Host "[管理员] 已发送优雅 Shutdown 帧，等待服务完成保存并退出..." -ForegroundColor Cyan
    } else {
        Write-Host "[警告] 未能通过命名管道发送优雅 Shutdown 帧，将等待后按兜底流程结束进程。" -ForegroundColor Yellow
    }
    $deadline = (Get-Date).AddMilliseconds(5000)
    while ((Get-Date) -lt $deadline) {
        $alive = @($pidList | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
        if ($alive.Count -eq 0) { break }
        Start-Sleep -Milliseconds 100
    }
    $alive = @($pidList | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
    if ($alive.Count -gt 0) {
        Write-Host ("[警告] 优雅退出等待超时，兜底结束目标服务进程（PID: {0}）..." -f ($alive -join ", ")) -ForegroundColor Yellow
        foreach ($targetPid in $alive) {
            Stop-Process -Id $targetPid -Force -ErrorAction SilentlyContinue
        }
        $killDeadline = (Get-Date).AddMilliseconds(1500)
        while ((Get-Date) -lt $killDeadline) {
            $remaining = @($pidList | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
            if ($remaining.Count -eq 0) { break }
            Start-Sleep -Milliseconds 100
        }
    }
    $remaining = @($pidList | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
    if ($remaining.Count -gt 0) {
        Write-Host ("[失败] 无法停止目标服务进程（PID: {0}）。" -f ($remaining -join ", ")) -ForegroundColor Red
        return
    }
    Write-Host "[管理员] 当前 Session 的已安装服务进程已停止。" -ForegroundColor Green
}

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator
)

if (-not $isAdmin) {
    # 先在当前用户会话把语言栏条目卸载掉；已安装服务由管理员阶段按路径匹配后优雅停止
    Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class InputTipUninstall {
    [DllImport("input.dll", CharSet = CharSet.Unicode)]
    public static extern bool InstallLayoutOrTip(string psz, uint dwFlags);
}
"@
    $tipId = "0804:{8B4F2C10-5E9A-4D73-9C41-7A2E6F8D3B19}{9C6A3D21-6F0B-4E84-AD52-8B3F709E4C2A}"
    [void][InputTipUninstall]::InstallLayoutOrTip($tipId, 1) # ILOT_UNINSTALL = 1

    Write-Host "[提示] 正在请求管理员权限注销 TSF DLL..." -ForegroundColor Yellow
    $p = Start-Process powershell.exe -Verb RunAs -ArgumentList "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`"" -PassThru -Wait
    if ($p.ExitCode -eq 0) {
        Write-Host "[完成] 管理员阶段已通过残留核查，星光输入法卸载完成。" -ForegroundColor Green
    } else {
        Write-Host ("[未完成] 管理员阶段卸载失败或检测到残留（ExitCode={0}），请查看上方提示。" -f $p.ExitCode) -ForegroundColor Red
    }
    exit $p.ExitCode
}

$regsvrFailed = $false
$regsvrExitCode = 0
Stop-InstalledService

if (Test-Path -LiteralPath $DllDst) {
    $reg = Start-Process -FilePath "$env:SystemRoot\System32\regsvr32.exe" -ArgumentList "/u", "/s", "`"$DllDst`"" -PassThru -Wait
    $regsvrExitCode = $reg.ExitCode
    if ($regsvrExitCode -ne 0) {
        $regsvrFailed = $true
        Write-Host ("[失败] regsvr32 /u 注销 TSF DLL 失败，ExitCode={0}（DLL: {1}）" -f $regsvrExitCode, $DllDst) -ForegroundColor Red
    } else {
        Write-Host "[管理员] regsvr32 /u 注销 TSF DLL 成功。" -ForegroundColor Green
    }
} else {
    Write-Host ("[管理员] 未找到 {0}，跳过 regsvr32 /u。" -f $DllDst) -ForegroundColor Cyan
}

$removeError = $null
if (Test-Path -LiteralPath $InstallRoot) {
    try {
        Remove-Item -LiteralPath $InstallRoot -Recurse -Force -ErrorAction Stop
        Write-Host ("[管理员] 已删除安装目录：{0}" -f $InstallRoot) -ForegroundColor Green
    } catch {
        $removeError = $_.Exception.Message
        Write-Host ("[失败] 删除安装目录时出错：{0}" -f $removeError) -ForegroundColor Red
    }
} else {
    Write-Host ("[管理员] 安装目录不存在，跳过删除：{0}" -f $InstallRoot) -ForegroundColor Cyan
}

# 卸载收尾残留核查：注册表 CLSID、TSF DLL/安装目录、已安装路径的残留进程
$residuals = New-Object System.Collections.Generic.List[string]
if (Test-Path -LiteralPath $ClsidRegPath) {
    $residuals.Add("注册表键仍存在：$ClsidRegPath")
}
if (Test-Path -LiteralPath $DllDst) {
    if ($removeError) {
        $residuals.Add("TSF DLL 仍存在（可能被某进程锁定，删除失败：$removeError）：$DllDst")
    } else {
        $residuals.Add("TSF DLL 仍存在：$DllDst")
    }
}
if (Test-Path -LiteralPath $InstallRoot) {
    $residuals.Add("安装目录仍有残留：$InstallRoot")
}
try {
    $residualProcesses = @(Get-CimInstance Win32_Process -Filter "Name = 'starlight-ime.exe'" -ErrorAction Stop |
        Where-Object { $_.ExecutablePath -and ($_.ExecutablePath.TrimEnd('\') -ieq $InstallExe.TrimEnd('\')) })
    foreach ($rp in $residualProcesses) {
        $residuals.Add(("已安装服务进程仍在运行：PID={0} (SessionId={1})" -f $rp.ProcessId, $rp.SessionId))
    }
} catch {
    $residuals.Add("无法枚举残留的已安装服务进程（核查不完整）：$($_.Exception.Message)")
}

if ($residuals.Count -gt 0) {
    Write-Host ""
    Write-Host "[未完全卸载] 残留核查发现以下项目：" -ForegroundColor Red
    foreach ($item in $residuals) {
        Write-Host ("  - {0}" -f $item) -ForegroundColor Red
    }
    Write-Host "[提示] 请关闭或重启相关软件，或注销/重启 Windows 后重新运行本卸载脚本，再确认是否清理干净。" -ForegroundColor Yellow
    exit 1
}
if ($regsvrFailed) {
    Write-Host ("[未完成] 残留核查未发现上述残留项，但 regsvr32 /u 返回失败（ExitCode={0}），卸载结果不可信，请重新运行卸载脚本。" -f $regsvrExitCode) -ForegroundColor Red
    exit 1
}
Write-Host "[完成] 已完全卸载星光输入法：注册表 CLSID 已删除，TSF DLL 与安装目录已移除，且无残留已安装服务进程。" -ForegroundColor Green
exit 0
