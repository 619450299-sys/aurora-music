@echo off
chcp 65001 >nul 2>&1
setlocal enabledelayedexpansion
title Aurora Music - 清理编译缓存

set "ROOT=%~dp0"
set "TGT=%ROOT%src-tauri\target"

if not exist "%TGT%" (
    echo.
    echo   没有找到 target 目录，说明还没编译过。
    echo   路径：%TGT%
    echo.
    pause
    exit /b 0
)

call :show_size "清理前"

echo   请选择要清理的层级：
echo.
echo     1  只清孤儿归档        ^(默认，最安全^)
echo     2  孤儿归档 + PDB 符号
echo     3  孤儿归档 + PDB + 增量缓存
echo     4  清空整个 target      ^(cargo clean^)
echo     0  退出
echo.

set "PICK=%~1"
if "%PICK%"=="" (
    choice /c 12340 /n /t 5 /d 1 /m "   5 秒内未选择则执行 1："
    set "PICK=!errorlevel!"
) else (
    echo   已指定：%PICK%
)

if "%PICK%"=="5" goto :quit
if "%PICK%"=="0" goto :quit
if "%PICK%"=="4" goto :lvl4
if "%PICK%"=="3" goto :lvl3
if "%PICK%"=="2" goto :lvl2
if "%PICK%"=="1" goto :lvl1
goto :quit

:lvl4
echo.
echo   [4] 正在清空整个 target ...
if exist "%TGT%" rd /s /q "%TGT%" 2>nul
if exist "%TGT%" (
    echo   !! 清空失败，多半是 tauri dev / cargo 正在运行，先关掉再试
    goto :done
)
echo   完成：整个 target 已删除，下次编译需要 5-10 分钟
goto :done

:lvl3
call :clean_incremental
:lvl2
call :clean_pdb
:lvl1
call :clean_tmp
goto :done

:clean_tmp
set "N=0"
for %%p in ("%TGT%\debug\deps" "%TGT%\release\deps" "%TGT%\debug" "%TGT%\release") do (
    if exist "%%~p" (
        for /d %%d in ("%%~p\.tmp*.temp-archive") do (
            if exist "%%~d" (
                rd /s /q "%%~d" 2>nul
                if not exist "%%~d" set /a N+=1
            )
        )
    )
)
echo.
echo   [1] 孤儿临时归档：已删除 !N! 个
exit /b 0

:clean_pdb
set "P=0"
for /r "%TGT%" %%f in (*.pdb) do (
    if exist "%%~f" (
        del /q "%%~f" 2>nul
        if not exist "%%~f" set /a P+=1
    )
)
echo   [2] 调试符号 .pdb ：已删除 !P! 个
echo       注意：断点将只能定位到函数级，重新编译后自动恢复
exit /b 0

:clean_incremental
if exist "%TGT%\debug\incremental" (
    rd /s /q "%TGT%\debug\incremental" 2>nul
    if exist "%TGT%\debug\incremental" (
        echo   [3] 增量缓存：删除失败（文件被占用）
    ) else (
        echo   [3] 增量缓存：已清空，下次编译会重建
    )
) else (
    echo   [3] 增量缓存：本来就不存在
)
exit /b 0

:show_size
echo.
echo   ============================================
echo    Aurora Music 编译缓存清理
echo   ============================================
for %%d in ("%TGT%" "%TGT%\debug" "%TGT%\release") do (
    if exist "%%~d" call :gb "%%~d"
)
echo.
exit /b 0

:gb
set "VAL=0"
for /f %%a in ('powershell -NoProfile -Command "[math]::Round((Get-ChildItem -LiteralPath '%~1' -Recurse -Force -EA SilentlyContinue ^| Measure-Object Length -Sum).Sum/1GB,2)"') do set "VAL=%%a"
if "%VAL%"=="" set "VAL=0"
echo    %~nx1  ...  %VAL% GB
exit /b 0

:done
echo.
call :show_size "清理后"
echo   完成。源码、release 目录里的 exe、.git 均未改动。
echo.
pause
exit /b 0

:quit
echo.
echo   已取消，什么也没动。
echo.
pause
exit /b 0
