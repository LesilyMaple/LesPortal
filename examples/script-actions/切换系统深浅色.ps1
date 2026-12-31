# LesPortal 内联脚本，使用 Windows PowerShell 5.1 静默运行。
$ErrorActionPreference = 'Stop'
$path = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'

# 系统和应用配色不同时，以系统为准。两项均未设置时按浅色处理。
if (-not (Test-Path -LiteralPath $path)) {
    New-Item -Path $path | Out-Null
}
$theme = Get-ItemProperty -LiteralPath $path
$current = $theme.SystemUsesLightTheme
if ($null -eq $current) {
    $current = $theme.AppsUseLightTheme
}
$next = if ($current -eq 0) { 1 } else { 0 }

# 通过 Windows 的 WM_SETTINGCHANGE 消息通知资源管理器和应用刷新配色。
Add-Type -Namespace LesPortal -Name Theme -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern IntPtr SendMessageTimeout(
    IntPtr hwnd, uint message, UIntPtr wParam, string lParam,
    uint flags, uint timeout, IntPtr result);
'@

foreach ($name in 'AppsUseLightTheme', 'SystemUsesLightTheme') {
    New-ItemProperty -LiteralPath $path -Name $name -Value $next -PropertyType DWord -Force | Out-Null
}

$sent = [LesPortal.Theme]::SendMessageTimeout(
    [IntPtr]0xFFFF, 0x001A, [UIntPtr]::Zero, 'ImmersiveColorSet', 0x0002, 200, [IntPtr]::Zero
)
if ($next) { '已切换到浅色模式' } else { '已切换到深色模式' }
if ($sent -eq [IntPtr]::Zero) {
    Write-Warning '刷新通知未完成，仍显示旧配色的应用可关闭后重新打开。'
}
