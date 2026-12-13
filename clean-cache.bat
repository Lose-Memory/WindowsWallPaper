@echo off
rem 一键清理项目过程缓存：调用同目录的 clean-cache.ps1（PowerShell 7 优先，
rem 没有时退回系统自带的 Windows PowerShell 5.1；两个版本下脚本都实测可用）。
rem 参数原样转发（例如 clean-cache.bat -WhatIf、clean-cache.bat -NoPause）。
rem 清什么、保护什么由 clean-cache.ps1 自己决定，这个文件只负责把它叫起来。
cd /d "%~dp0"
where pwsh >nul 2>nul
if %errorlevel%==0 (
  pwsh -NoProfile -ExecutionPolicy Bypass -File "%~dp0clean-cache.ps1" %*
) else (
  powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0clean-cache.ps1" %*
)