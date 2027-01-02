# Add or remove just the Qore folder without expanding other PATH entries.
param(
    [Parameter(Mandatory=$true)][ValidateSet('add','remove')][string]$Step,
    [Parameter(Mandatory=$true)][string]$Folder,
    [ValidateSet('User','Machine')][string]$Scope = 'User'
)
$ErrorActionPreference = 'Stop'
if ($Scope -eq 'Machine') {
    $expected = Join-Path $env:ProgramW6432 'Qore'
    if (-not [string]::Equals($Folder.TrimEnd('\'), $expected, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Machine PATH may only contain the protected Program Files Qore folder.'
    }
    $base = [Microsoft.Win32.RegistryKey]::OpenBaseKey('LocalMachine', 'Registry64')
    $key = $base.OpenSubKey('SYSTEM\CurrentControlSet\Control\Session Manager\Environment', $true)
} else {
    $base = [Microsoft.Win32.Registry]::CurrentUser
    $key = $base.OpenSubKey('Environment', $true)
}
if ($null -eq $key) { throw "Cannot open $Scope environment registry key." }
try {
    $old = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    $list = @($old -split ';' | Where-Object {
        $_ -and -not [string]::Equals($_.Trim().TrimEnd('\'), $Folder.TrimEnd('\'), [StringComparison]::OrdinalIgnoreCase)
    })
    if ($Step -eq 'add') { $list += $Folder }
    $new = $list -join ';'
    if ($new -ne $old) { $key.SetValue('Path', $new, 'ExpandString') }
} finally {
    $key.Close()
    if ($Scope -eq 'Machine') { $base.Close() }
}
