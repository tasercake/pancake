param([Parameter(Mandatory = $true)][string]$Binary)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms

function Find-Control($Window, $Id) {
    $property = [System.Windows.Automation.AutomationElement]::AutomationIdProperty
    $condition = [System.Windows.Automation.PropertyCondition]::new($property, $Id)
    $Window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

function Assert-Control($Window, $Id, $Type, $Label) {
    $control = Find-Control $Window $Id
    if ($null -eq $control -or $control.Current.Name -ne $Label -or
        $control.Current.ControlType -ne $Type -or !$control.Current.IsEnabled) {
        throw "Expected $Label ($Id) in the Windows accessibility tree."
    }
    $control
}

$fixture = (Resolve-Path (Join-Path $PSScriptRoot '../../assets/quickstart')).Path
$profile = Join-Path ([System.IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
$env:PANCAKE_STATE_DIR = $profile
$env:SLINT_BACKEND = 'winit-software'
$app = Start-Process -PassThru (Resolve-Path $Binary) -ArgumentList @(
    '"' + (Join-Path $fixture 'focus-near.png') + '"'
    '"' + (Join-Path $fixture 'focus-far.png') + '"'
)
try {
    if (!$app.WaitForInputIdle(20000)) { throw 'Pancake did not open its workspace.' }
    $app.Refresh()
    if ($app.MainWindowHandle -eq [IntPtr]::Zero) { throw 'Pancake has no desktop window.' }
    $window = [System.Windows.Automation.AutomationElement]::FromHandle($app.MainWindowHandle)
    $button = [System.Windows.Automation.ControlType]::Button
    $combo = [System.Windows.Automation.ControlType]::ComboBox
    $null = Assert-Control $window 'import.files' $button "Open files$([char]0x2026)"
    $null = Assert-Control $window 'stack.start' $button 'Start stack'
    $null = Assert-Control $window 'stack.method' $combo 'Stack method'

    $shell = New-Object -ComObject WScript.Shell
    if (!$shell.AppActivate($app.Id)) { throw 'Pancake could not receive keyboard input.' }
    $settings = Assert-Control $window 'settings.open' $button 'Preferences'
    $settings.SetFocus()
    $null = $app.WaitForInputIdle(10000)
    [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
    $null = $app.WaitForInputIdle(10000)
    $null = Assert-Control $window 'settings.theme' $combo 'Theme'
    [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
    $null = $app.WaitForInputIdle(10000)
    $settings = Assert-Control $window 'settings.open' $button 'Preferences'
    if (!$settings.Current.HasKeyboardFocus) { throw 'Preferences did not restore keyboard focus.' }
    Write-Output 'UI Automation roles, names, keyboard activation, and focus restoration passed.'
} finally {
    if (!$app.HasExited) { Stop-Process -Id $app.Id }
    if (Test-Path -LiteralPath $profile) { Remove-Item -LiteralPath $profile -Recurse }
}
