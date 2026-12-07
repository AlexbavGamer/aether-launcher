@echo off
:: release.bat — corta uma release do Stratus Launcher no GitHub.
::
:: Calcula a proxima versao pelo esquema 0.1.<nº de commits>
:: (o mesmo do build), mostra a versao e a tag, pede confirmacao,
:: cria a tag e envia para o GitHub — o envio dispara o workflow
:: "Release" (.github/workflows/release.yml), que builda os
:: binarios (Windows + Linux) e publica a GitHub Release.
::
:: Antes de rodar: git pull (para a tag apontar para o HEAD atual).
:: Se a arvore estiver suja, o script avisa mas nao trava: a tag
:: aponta para o HEAD de qualquer jeito e o workflow grava a
:: versao da tag nos arquivos antes de buildar.
setlocal
cd /d "%~dp0"

echo ============================================
echo  Stratus Launcher - Cortar release no GitHub
echo ============================================

where git >nul 2>&1
if errorlevel 1 (
    echo ERRO: git nao encontrado no PATH.
    pause
    exit /b 1
)

for /f "usebackq delims=" %%i in (`git rev-list --count HEAD`) do set COUNT=%%i
if not defined COUNT (
    echo ERRO: nao consegui contar os commits. O repo esta ok?
    pause
    exit /b 1
)
set VERSION=0.1.%COUNT%
set TAG=v%VERSION%

:: A tag ja existe (local ou no GitHub)? Versao ja lancada: pare.
git rev-parse --verify --quiet %TAG% >nul 2>&1
if not errorlevel 1 (
    echo ERRO: a tag %TAG% ja existe localmente - essa versao ja foi lancada.
    echo Faca um commit novo e rode de novo.
    pause
    exit /b 1
)
git ls-remote --tags origin %TAG% | findstr /R /C:"refs/tags/%TAG%$" >nul 2>&1
if not errorlevel 1 (
    echo ERRO: a tag %TAG% ja existe no GitHub - essa versao ja foi lancada.
    echo Faca um commit novo e rode de novo.
    pause
    exit /b 1
)

:: Arvore suja? Avisa, mas nao trava.
git status --porcelain | findstr /R "." >nul 2>&1
if not errorlevel 1 (
    echo.
    echo AVISO: a arvore tem alteracoes nao commitadas:
    git status --short
    echo A tag vai apontar para o HEAD atual (sem as alteracoes locais).
    echo.
)

echo.
echo Versao: %VERSION%
echo Tag:    %TAG%
echo.
choice /C SN /M "Criar a tag %TAG% e enviar para o GitHub (dispara a release)?"
if errorlevel 2 (
    echo Cancelado.
    exit /b 0
)

git tag %TAG%
if errorlevel 1 (
    echo ERRO ao criar a tag.
    pause
    exit /b 1
)
git push origin %TAG%
if errorlevel 1 (
    echo ERRO ao enviar a tag. A tag local %TAG% foi criada - apague com "git tag -d %TAG%" se quiser tentar de novo.
    pause
    exit /b 1
)

echo.
echo ============================================
echo  Tag %TAG% enviada! O workflow "Release" ja esta rodando:
echo  https://github.com/AlexbavGamer/stratus-launcher/actions
echo  A release aparece em:
echo  https://github.com/AlexbavGamer/stratus-launcher/releases
echo ============================================
pause
