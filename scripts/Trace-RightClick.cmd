@echo off
setlocal DisableDelayedExpansion
set "LESPORTAL_TRACE_DIRECTORY=%~dp0..\target\x86_64-pc-windows-msvc\release"
if not exist "%LESPORTAL_TRACE_DIRECTORY%\lesportal-desktop.exe" (
    echo The desktop Host was not found in the portable release directory.
    pause
    exit /b 1
)

set "LESPORTAL_RIGHT_CLICK_TRACE=1"
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command ^
    "$ErrorActionPreference = 'Stop';" ^
    "$sessionId = [Diagnostics.Process]::GetCurrentProcess().SessionId;" ^
    "$existing = Get-Process -Name lesportal-debug,lesportal-desktop,lesportal-host -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -eq $sessionId };" ^
    "if ($existing) { Write-Host 'LesPortal is already running. Choose Exit in its tray menu, then run this script again.'; exit 2 };" ^
    "$directory = (Get-Item -LiteralPath $env:LESPORTAL_TRACE_DIRECTORY).FullName;" ^
    "$started = [DateTime]::UtcNow;" ^
    "$process = Start-Process -FilePath (Join-Path $directory 'lesportal-desktop.exe') -WorkingDirectory $directory -PassThru;" ^
    "Write-Host 'Right-click twice on the desktop and twice in the affected app. Close each menu with Esc. Then exit LesPortal from its main window.';" ^
    "$process.WaitForExit();" ^
    "$file = Get-Item -LiteralPath (Join-Path $env:TEMP 'LesPortal-right-click.log') -ErrorAction SilentlyContinue;" ^
    "if (!$file -or $file.LastWriteTimeUtc -lt $started -or (Get-Content -LiteralPath $file.FullName -TotalCount 1) -cne ('LesPortal right-click trace host_pid=' + $process.Id)) { Write-Host 'No trace from this launch. Exit all LesPortal instances and retry with the current desktop build.'; exit 1 };" ^
    "Write-Host ('Trace saved to ' + $file.FullName);"
set "traceExit=%errorlevel%"
pause
exit /b %traceExit%
