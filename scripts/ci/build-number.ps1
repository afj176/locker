#Requires -Version 7.4
# The build number both phone stores see for one Locker version. Stores refuse a
# number they have seen, so it grows with the version and with each new attempt
# at the same version: 0.2.18, first attempt, is 201801.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string] $Version,
    [ValidateRange(1, 99)][int] $Attempt = 1
)
$parts=[int[]]$Version.Split('.')
if ($parts[0] -gt 20 -or $parts[1] -gt 999 -or $parts[2] -gt 999) {throw 'Version is too large for a store build number'}
($parts[0]*1000000 + $parts[1]*1000 + $parts[2])*100 + $Attempt
