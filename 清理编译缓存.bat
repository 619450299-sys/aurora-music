@echo off
chcp 936 >nul 2>&1
setlocal enabledelayedexpansion
title Aurora Music - 清理编译缓存

set "TGT=%~dp0src-tauri\target"
if not exist "%TGT%" goto notfound

call :size
echo.
echo   1 = 只清孤儿归档  - 默认，最安全
echo   2 = 孤儿 + PDB 调试符号
echo   3 = 孤儿 + PDB + 增量缓存
echo   4 = 清空整个 target  - cargo clean
echo   0 = 退出
echo.

set "PICK=%~1"
if "%PICK%"=="" (
    choice /c 12340 /n /t 5 /d 1 /m "  5 秒内不选则执行 1: "
    set "PICK=!errorlevel!"
) else (
    echo   Zhiding: %PICK%
)

if "%PICK%"=="5" goto quit
if "%PICK%"=="0" goto quit
if "%PICK%"=="4" goto lvl4
if "%PICK%"=="3" goto lvl3
if "%PICK%"=="2" goto lvl2
if "%PICK%"=="1" goto lvl1
goto quit

:lvl4
echo.
echo   [4] 正在清空整个 target ...
rd /s /q "%TGT%" 2>nul
if exist "%TGT%" (
    echo   失败: 先关掉 tauri dev / cargo 再试
    goto done
)
echo   完成: target 已删除, 下次编译需 5-10 分钟
goto done

:lvl3
if exist "%TGT%\debug\incremental" (
    rd /s /q "%TGT%\debug\incremental" 2>nul
    if exist "%TGT%\debug\incremental" (
        echo   [3] 增量缓存: 删除失败, 文件被占用
    ) else (
        echo   [3] 增量缓存: 已清空
    )
) else (
    echo   [3] 增量缓存: 本来就不存在
)

:lvl2
set "P=0"
if exist "%TGT%\debug" (
    for /r "%TGT%\debug" %%f in (*.pdb) do (
        del /q "%%~f" 2>nul
        if not exist "%%~f" set /a P+=1
    )
)
if exist "%TGT%\release" (
    for /r "%TGT%\release" %%f in (*.pdb) do (
        del /q "%%~f" 2>nul
        if not exist "%%~f" set /a P+=1
    )
)
echo   [2] PDB 调试符号: 删除 !P! 个

:lvl1
set "N=0"
if exist "%TGT%\debug\deps" (
    for /d %%d in ("%TGT%\debug\deps\.tmp*.temp-archive") do (
        if exist "%%~d" (
            rd /s /q "%%~d" 2>nul
            if not exist "%%~d" set /a N+=1
        )
    )
)
if exist "%TGT%\release\deps" (
    for /d %%d in ("%TGT%\release\deps\.tmp*.temp-archive") do (
        if exist "%%~d" (
            rd /s /q "%%~d" 2>nul
            if not exist "%%~d" set /a N+=1
        )
    )
)
echo   [1] 孤儿临时归档: 删除 !N! 个
goto done

:size
echo.
echo   ============================================
echo    Aurora Music  编译缓存清理
echo   ============================================
if exist "%TGT%" call :gb "%TGT%" target
if exist "%TGT%\debug" call :gb "%TGT%\debug" debug
if exist "%TGT%\release" call :gb "%TGT%\release" release
echo.
exit /b 0

:gb
set "VAL=0"
for /f %%a in ('powershell -NoProfile -Command "[math]::Round((Get-ChildItem -LiteralPath '%~1' -Recurse -Force -EA SilentlyContinue ^| Measure-Object Length -Sum).Sum/1GB,2)"') do set "VAL=%%a"
if "%VAL%"=="" set "VAL=0"
echo    %2 = %VAL% GB
exit /b 0

:done
echo.
call :size
echo   完成. 源码 / release 里的 exe / .git 均未改动.
echo.

goto quit

:notfound
echo   %TGT%
echo   没有找到 target 目录, 说明还没编译过.
echo.

:quit
echo   按任意键继续...
pause >nul
exit /b 0
