# ʃ# toolchain launcher (PowerShell).
$cli = Join-Path $PSScriptRoot '..\cli\esh_cli.py'
if (Get-Command py -ErrorAction SilentlyContinue) { & py -3 $cli @args }
else { & python $cli @args }
exit $LASTEXITCODE
