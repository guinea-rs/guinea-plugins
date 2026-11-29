param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [string]$PidFile
)
$ErrorActionPreference = 'Stop'
if (-not $env:GUINEA_WINUI_TEST_TOOLS) { throw 'Set GUINEA_WINUI_TEST_TOOLS to Guinea tools/winui-tests' }
. (Join-Path $env:GUINEA_WINUI_TEST_TOOLS 'uia.ps1')
Test-Fixture $Executable $PidFile {
    param($window)
    $null = Wait-Until 'initial English language' { (Find-ById $window 'language').Current.Name -eq 'in en' }
    Invoke-Element (Wait-Until 'Russian switch' { Find-ById $window 'russian' })
    $null = Wait-Until 'updated Russian language' { (Find-ById $window 'language').Current.Name -eq 'in ru' }
    Write-Output 'PASS L10nSwitch changed installed state and native text through UIA Invoke'
}
