param([Parameter(Mandatory = $true)][string]$Binary)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms, WindowsBase
$assemblies = @(
    [System.Windows.Automation.AutomationElement].Assembly.Location
    [System.Windows.Automation.AutomationEvent].Assembly.Location
    [System.Windows.Rect].Assembly.Location
)
Add-Type -ReferencedAssemblies $assemblies -TypeDefinition @'
using System;
using System.Threading;
using System.Windows.Automation;

public sealed class PancakeDesktopEvents : IDisposable
{
    private readonly AutoResetEvent changed = new AutoResetEvent(false);

    public PancakeDesktopEvents()
    {
        Automation.AddAutomationEventHandler(WindowPattern.WindowOpenedEvent,
            AutomationElement.RootElement, TreeScope.Descendants, (source, args) => changed.Set());
        Automation.AddStructureChangedEventHandler(AutomationElement.RootElement,
            TreeScope.Subtree, (source, args) => changed.Set());
        Automation.AddAutomationFocusChangedEventHandler((source, args) => changed.Set());
    }

    public bool Wait(int milliseconds)
    {
        return changed.WaitOne(milliseconds);
    }

    public void Dispose()
    {
        Automation.RemoveAllEventHandlers();
        changed.Dispose();
    }
}
'@

function Wait-ForDesktop($Read, $Description) {
    $deadline = [System.Diagnostics.Stopwatch]::StartNew()
    do {
        $result = & $Read
        if ($result) { return $result }
        if ($app.HasExited) { throw "Pancake exited with code $($app.ExitCode) before $Description." }
        $remaining = 20000 - [int]$deadline.ElapsedMilliseconds
    } while ($remaining -gt 0 -and $events.Wait($remaining))
    throw "Did not observe $Description through Windows UI Automation."
}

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
$null = New-Item -ItemType Directory -Path $profile
$errors = Join-Path $profile 'session-errors.txt'
$env:PANCAKE_STATE_DIR = $profile
$env:PANCAKE_DEFAULT_DEVICE = 'cpu'
$env:SLINT_BACKEND = 'winit-software'
$events = New-Object PancakeDesktopEvents
$app = $null
try {
    $app = Start-Process -PassThru (Resolve-Path $Binary) -RedirectStandardError $errors -ArgumentList @(
        '"' + (Join-Path $fixture 'focus-near.png') + '"'
        '"' + (Join-Path $fixture 'focus-far.png') + '"'
    )
    $window = Wait-ForDesktop {
        $app.Refresh()
        if ($app.MainWindowHandle -ne [IntPtr]::Zero) {
            [System.Windows.Automation.AutomationElement]::FromHandle($app.MainWindowHandle)
        }
    } 'the desktop window'
    $null = Wait-ForDesktop { Find-Control $window 'import.files' } 'the workspace controls'
    $button = [System.Windows.Automation.ControlType]::Button
    $combo = [System.Windows.Automation.ControlType]::ComboBox
    $null = Assert-Control $window 'import.files' $button "Open files$([char]0x2026)"
    $null = Assert-Control $window 'stack.start' $button 'Start stack'
    $null = Assert-Control $window 'stack.method' $combo 'Stack method'

    $shell = New-Object -ComObject WScript.Shell
    if (!$shell.AppActivate($app.Id)) { throw 'Pancake could not receive keyboard input.' }
    $settings = Assert-Control $window 'settings.open' $button 'Preferences'
    $settings.SetFocus()
    $null = Wait-ForDesktop { (Find-Control $window 'settings.open').Current.HasKeyboardFocus } 'focus on Preferences'
    [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
    $null = Wait-ForDesktop { Find-Control $window 'settings.theme' } 'the Preferences page'
    $null = Assert-Control $window 'settings.theme' $combo 'Theme'
    [System.Windows.Forms.SendKeys]::SendWait('{ESC}')
    $null = Wait-ForDesktop { (Find-Control $window 'settings.open').Current.HasKeyboardFocus } 'restored Preferences focus'
    Write-Output 'UI Automation roles, names, keyboard activation, and focus restoration passed.'
} finally {
    if ($app -and !$app.HasExited) {
        Stop-Process -Id $app.Id
        $app.WaitForExit()
    }
    if (Test-Path -LiteralPath $errors) { Get-Content -LiteralPath $errors }
    $events.Dispose()
    if (Test-Path -LiteralPath $profile) { Remove-Item -LiteralPath $profile -Recurse }
}
