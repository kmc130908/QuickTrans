; QuickTrans v3.0 Rust 原生单文件版安装包（零 .NET 运行时依赖，开箱即用）
; 内置精简 Vulkan 引擎：支持 NVIDIA / AMD / Intel GPU 加速，并保留 CPU 兜底

#define AppName "QuickTrans"
#define AppVersion "3.0.0"
#define AppExe "QuickTrans.exe"

[Setup]
AppId={{C7D2E9A4-51B8-4F3C-8D6E-9A4B2F7E1D58}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion} (Rust 原生 Vulkan 版)
AppPublisher=QuickTrans
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName} (Vulkan GPU 版)
Compression=lzma2/max
SolidCompression=yes
OutputDir=D:\QuickTrans-Dev\dist\v{#AppVersion}
OutputBaseFilename=QuickTrans-Vulkan-Lite-Setup-{#AppVersion}
WizardStyle=modern
InfoBeforeFile=D:/QuickTrans-Dev/installer-readme-vulkan.txt
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
LanguageDetectionMethod=uilanguage
ShowLanguageDialog=yes

[Languages]
Name: "chinesesimplified"; MessagesFile: "ChineseSimplified.isl"
Name: "chinesetraditional"; MessagesFile: "ChineseTraditional.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"

[CustomMessages]
chinesesimplified.DesktopIcon=创建桌面快捷方式
chinesesimplified.AdditionalTasks=附加任务：
chinesesimplified.TypeDefault=按需勾选模型（也可装完后再下载）
chinesesimplified.CompModels=翻译模型（可多选，也可装完在软件里下载）
chinesesimplified.CompQwen06=Qwen3-0.6B · 378MB · 速度最快，适合看大意
chinesesimplified.CompQwen17=Qwen3-1.7B · 1.03GB · 质量更好，综合推荐
chinesesimplified.CompHymt2=Hy-MT2-1.8B · 1.06GB · 专用翻译模型，质量最稳
chinesesimplified.IconModels=模型文件夹
chinesesimplified.IconReadme=使用说明
chinesesimplified.IconUninstall=卸载
chinesesimplified.LaunchApp=立即启动

chinesetraditional.DesktopIcon=建立桌面捷徑
chinesetraditional.AdditionalTasks=附加工作：
chinesetraditional.TypeDefault=按需勾選模型（也可裝完後再下載）
chinesetraditional.CompModels=翻譯模型（可多選，也可裝完在軟體中下載）
chinesetraditional.CompQwen06=Qwen3-0.6B · 378MB · 速度最快，適合看大意
chinesetraditional.CompQwen17=Qwen3-1.7B · 1.03GB · 品質更好，綜合推薦
chinesetraditional.CompHymt2=Hy-MT2-1.8B · 1.06GB · 專用翻譯模型，品質最穩
chinesetraditional.IconModels=模型資料夾
chinesetraditional.IconReadme=使用說明
chinesetraditional.IconUninstall=解除安裝
chinesetraditional.LaunchApp=立即啟動

english.DesktopIcon=Create a desktop shortcut
english.AdditionalTasks=Additional shortcuts:
english.TypeDefault=Select models as needed (can also download later)
english.CompModels=Offline Translation Models (optional)
english.CompQwen06=Qwen3-0.6B · 378MB · Fastest response & lightest
english.CompQwen17=Qwen3-1.7B · 1.03GB · Balanced quality & speed (Recommended)
english.CompHymt2=Hy-MT2-1.8B · 1.06GB · Dedicated MT model, very stable
english.IconModels=Models Folder
english.IconReadme=README
english.IconUninstall=Uninstall
english.LaunchApp=Launch

japanese.DesktopIcon=デスクトップにショートカットを作成
japanese.AdditionalTasks=追加タスク:
japanese.TypeDefault=必要に応じてモデルを選択（後でダウンロードも可）
japanese.CompModels=オフライン翻訳モデル（任意）
japanese.CompQwen06=Qwen3-0.6B · 378MB · 最軽量・最速応答
japanese.CompQwen17=Qwen3-1.7B · 1.03GB · 品質と速度のバランス推奨
japanese.CompHymt2=Hy-MT2-1.8B · 1.06GB · 翻訳専用モデル・安定高品質
japanese.IconModels=モデルフォルダ
japanese.IconReadme=説明書
japanese.IconUninstall=アンインストール
japanese.LaunchApp=今すぐ起動

korean.DesktopIcon=바탕 화면 바로 가기 만들기
korean.AdditionalTasks=추가 작업:
korean.TypeDefault=필요한 모델 선택(설치 후 다운로드 가능)
korean.CompModels=오프라인 번역 모델(선택 사항)
korean.CompQwen06=Qwen3-0.6B · 378MB · 가장 빠르고 가벼움
korean.CompQwen17=Qwen3-1.7B · 1.03GB · 균형 잡힌 품질(추천)
korean.CompHymt2=Hy-MT2-1.8B · 1.06GB · 전용 번역 모델·안정적
korean.IconModels=모델 폴더
korean.IconReadme=사용 설명서
korean.IconUninstall=제거
korean.LaunchApp=지금 실행

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopIcon}"; GroupDescription: "{cm:AdditionalTasks}"; Flags: unchecked

[Types]
Name: "default"; Description: "{cm:TypeDefault}"; Flags: iscustom

[Components]
Name: "models"; Description: "{cm:CompModels}"; Types: default
Name: "models\qwen06"; Description: "{cm:CompQwen06}"; Types: default
Name: "models\qwen17"; Description: "{cm:CompQwen17}"; Types: default
Name: "models\hymt2"; Description: "{cm:CompHymt2}"; Types: default

[Files]
Source: "D:\QuickTrans-Dev\rust-gpui\target\release\QuickTrans.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "D:\QuickTrans-Dev\README.md"; DestDir: "{app}"; Flags: ignoreversion
; 精简 Vulkan 引擎装进 engine 目录（含 ggml-vulkan.dll 及全部 CPU 指令集兜底变体）
Source: "D:\QuickTrans-Dev\engine-vulkan\*"; DestDir: "{app}\engine"; Flags: ignoreversion recursesubdirs createallsubdirs

[Dirs]
Name: "{app}\text-models"; Permissions: users-modify
Name: "{app}\vision-models"; Permissions: users-modify
Name: "{app}\ocr-models"; Permissions: users-modify

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\{cm:IconModels}"; Filename: "{app}\text-models"
Name: "{group}\{cm:IconReadme}"; Filename: "{app}\README.md"
Name: "{group}\{cm:IconUninstall} {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Parameters: "{code:GetLaunchParams}"; Description: "{cm:LaunchApp} {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\config.json"
Type: files; Name: "{app}\history.json"
Type: files; Name: "{app}\ocr_history.json"
Type: files; Name: "{app}\quicktrans.log"

[Code]
procedure InitializeWizard();
var
  i: Integer;
begin
  if WizardForm.ComponentsList <> nil then
    for i := 0 to WizardForm.ComponentsList.Items.Count - 1 do
      WizardForm.ComponentsList.Checked[i] := False;
end;

function GetLaunchParams(Param: String): String;
var
  s, p: String;
begin
  p := '--install-lang=' + ActiveLanguage;
  s := '';
  if WizardIsComponentSelected('models\qwen06') then
    s := s + 'model-qwen3-06b,';
  if WizardIsComponentSelected('models\qwen17') then
    s := s + 'model-qwen3-17b,';
  if WizardIsComponentSelected('models\hymt2') then
    s := s + 'model-hymt2-18b,';

  if Length(s) > 0 then
    p := p + ' --install-components=' + Copy(s, 1, Length(s) - 1);

  Result := p;
end;
