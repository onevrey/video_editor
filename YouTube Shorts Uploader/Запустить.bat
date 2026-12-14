@echo off
chcp 65001 >nul
title YouTube Shorts Uploader
cd /d "%~dp0"

rem Окружение храним вне OneDrive, чтобы синхронизация не мешала работе.
set "VENV=%LOCALAPPDATA%\YouTubeShortsUploader\venv"
set "PY=%VENV%\Scripts\python.exe"

if not exist "%PY%" goto setup
"%PY%" -c "import playwright" >nul 2>&1
if errorlevel 1 goto setup
goto run

:setup
echo.
echo Первый запуск: готовлю окружение, это займет пару минут...
if exist "%VENV%" rmdir /s /q "%VENV%"
py -3 -m venv "%VENV%" 2>nul
if errorlevel 1 python -m venv "%VENV%"
if not exist "%PY%" goto fail
"%PY%" -m pip install --upgrade pip --quiet
"%PY%" -m pip install -r "%~dp0requirements.txt"
if errorlevel 1 goto fail
goto run

:run
"%PY%" "%~dp0main.py" %*
echo.
pause
exit /b 0

:fail
echo.
echo Не удалось подготовить окружение.
echo Проверьте, что установлен Python 3.10 или новее (команда: py --version).
echo.
pause
exit /b 1
