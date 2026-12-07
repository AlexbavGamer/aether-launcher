@echo off
setlocal
cd /d "%~dp0"

echo ============================================
echo  Stratus Launcher - Pull + Versao + Build Frontend + Tauri
echo ============================================

if not exist "frontend\package.json" (
    echo ERRO: este .bat precisa estar na raiz do repositorio, junto da pasta frontend.
    echo Mova o build-all.bat para E:\stratus-launcher e rode de novo.
    pause
    exit /b 1
)
if not exist "apps\desktop\Cargo.toml" (
    echo ERRO: nao achei apps\desktop\Cargo.toml. Este .bat precisa estar na raiz do repositorio.
    pause
    exit /b 1
)

echo [1/4] Atualizando repositorio (git pull)...
git pull
if errorlevel 1 (
    echo ERRO no git pull.
    pause
    exit /b 1
)

echo.
echo [2/4] Sincronizando versao com o git (0.1.^<numero de commits^>)...
:: A versao segue o numero de commits: cada commit novo = versao
:: nova; dois builds do mesmo commit = mesma versao. O script
:: escreve nos 4 lugares (tauri.conf.json, package.json,
:: Cargo.toml, version.ts) e so muda o que mudou. Sem git ele
:: avisa e mantem a versao atual — este passo nunca quebra o
:: build, entao nao ha checagem de errorlevel aqui.
call node scripts\sync-version.mjs

echo.
echo [3/4] Buildando frontend...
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
echo [4/4] Buildando Tauri (release)...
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
echo  Executavel: %~dp0target\release\stratus-launcher.exe
echo  Instaladores: %~dp0target\release\bundle\
echo ============================================
pause
