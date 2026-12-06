@echo off
rem ʃ# toolchain launcher (Windows cmd).
where py >nul 2>nul && (py -3 "%~dp0..\cli\esh_cli.py" %* & exit /b %errorlevel%)
python "%~dp0..\cli\esh_cli.py" %*
exit /b %errorlevel%
