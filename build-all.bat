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
echo [2b/4] Carregando chave de assinatura do updater...
:: A chave privada NUNCA entra no repo/.bat: fica fora dele, so o
:: caminho vai por env. Override: set STRATUS_SIGNING_KEY=C:\\caminho\\chave.key
:: A senha (TAURI_SIGNING_PRIVATE_KEY_PASSWORD) tambem nunca entra
:: no repo/.bat: le de %USERPROFILE%\.tauri\stratus-launcher.password.txt
:: (fora dele); override: defina a variavel no ambiente.
if not defined STRATUS_SIGNING_PASSWORD_FILE set "STRATUS_SIGNING_PASSWORD_FILE=%USERPROFILE%\.tauri\stratus-launcher.password.txt"
if not defined STRATUS_SIGNING_KEY set "STRATUS_SIGNING_KEY=%USERPROFILE%\.tauri\stratus-launcher.key"
if not exist "%STRATUS_SIGNING_KEY%" (
    echo ERRO: chave de assinatura nao encontrada em "%STRATUS_SIGNING_KEY%".
    echo Gere com: cargo tauri signer generate -w "%USERPROFILE%\.tauri\stratus-launcher.key"
    echo ou aponte STRATUS_SIGNING_KEY para o arquivo da chave.
    pause
    exit /b 1
)
if not defined TAURI_SIGNING_PRIVATE_KEY (
    for /f "delims=" %%K in ('type "%STRATUS_SIGNING_KEY%"') do set "TAURI_SIGNING_PRIVATE_KEY=%%K"
)
if not defined TAURI_SIGNING_PRIVATE_KEY_PASSWORD (
    if exist "%STRATUS_SIGNING_PASSWORD_FILE%" (
        for /f "delims=" %%P in ('type "%STRATUS_SIGNING_PASSWORD_FILE%"') do set "TAURI_SIGNING_PRIVATE_KEY_PASSWORD=%%P"
    )
)
if not defined TAURI_SIGNING_PRIVATE_KEY_PASSWORD set /p "TAURI_SIGNING_PRIVATE_KEY_PASSWORD=Senha da chave de assinatura (minisign): "
if not defined TAURI_SIGNING_PRIVATE_KEY_PASSWORD (
    echo ERRO: senha da chave nao encontrada em "%STRATUS_SIGNING_PASSWORD_FILE%" nem no ambiente.
    pause
    exit /b 1
)
echo Chave de assinatura: %STRATUS_SIGNING_KEY%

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
    echo ERRO no build do Tauri. O artefato do updater exige a chave minisign (TAURI_SIGNING_PRIVATE_KEY); veja o passo [2b/4].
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
