# Adds a folder to the PATH of this person, or takes it off again.
param([string]$Step, [string]$Folder)
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
# As it is written, with names such as %USERPROFILE% kept.
$old = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$list = @($old -split ';' | Where-Object { $_ -and $_.TrimEnd('\') -ne $Folder.TrimEnd('\') })
if ($Step -eq 'add') { $list += $Folder }
$new = $list -join ';'
if ($new -ne $old) { $key.SetValue('Path', $new, 'ExpandString') }
$key.Close()
