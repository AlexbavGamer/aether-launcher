@echo off
setlocal
cd /d "%~dp0"

echo ============================================
echo  Aether Launcher - Pull + Build Frontend + Tauri
echo ============================================

if not exist "frontend\package.json" (
    echo ERRO: este .bat precisa estar na raiz do repositorio, junto da pasta frontend.
    echo Mova o build-all.bat para E:\aether-launcher e rode de novo.
    pause
    exit /b 1
)
if not exist "apps\desktop\Cargo.toml" (
    echo ERRO: nao achei apps\desktop\Cargo.toml. Este .bat precisa estar na raiz do repositorio.
    pause
    exit /b 1
)

echo [1/3] Atualizando repositorio (git pull)...
git pull
if errorlevel 1 (
    echo ERRO no git pull.
    pause
    exit /b 1
)

echo.
echo [2/3] Buildando frontend...
cd frontend || (
    echo ERRO: nao consegui entrar na pasta frontend.
    pause
    exit /b 1
)
if not exist "node_modules" (
    echo node_modules nao encontrado, instalando dependencias...
    call npm install
    if errorlevel 1 (
        echo ERRO no npm install.
        pause
        exit /b 1
    )
)
call npm run build
if errorlevel 1 (
    echo ERRO no build do frontend.
    pause
    exit /b 1
)

echo.
echo [3/3] Buildando Tauri (release)...
cd ..\apps\desktop || (
    echo ERRO: nao consegui entrar na pasta apps\desktop.
    pause
    exit /b 1
)
:: Usa todos os nucleos desta maquina: .cargo/config.toml fixa jobs = 2
:: para a VM Linux (memoria apertada); a variavel de ambiente tem
:: precedencia sobre o arquivo, entao o build no Windows usa todos
:: os nucleos. Se o build estourar a memoria, use metade dos nucleos:
:: set /a CARGO_BUILD_JOBS=%NUMBER_OF_PROCESSORS%/2
set CARGO_BUILD_JOBS=%NUMBER_OF_PROCESSORS%
call cargo tauri build
if errorlevel 1 (
    echo ERRO no build do Tauri.
    pause
    exit /b 1
)

echo.
echo ============================================
echo  Build concluido com sucesso!
echo  Executavel: %~dp0target\release\aether-launcher.exe
echo  Instaladores: %~dp0target\release\bundle\
echo ============================================
pause
