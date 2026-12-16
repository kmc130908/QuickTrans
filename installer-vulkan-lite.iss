; QuickTrans v3.1 Rust 原生单文件版安装包（零 .NET 运行时依赖，开箱即用）
; 内置精简 Vulkan 引擎：支持 NVIDIA / AMD / Intel GPU 加速，并保留 CPU 兜底

#define AppName "QuickTrans"
#define AppVersion "3.1.1"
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
OutputBaseFilename=QuickTrans-Setup-{#AppVersion}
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
chinesesimplified.IconModels=模型文件夹
chinesesimplified.IconReadme=使用说明
chinesesimplified.IconUninstall=卸载
chinesesimplified.LaunchApp=立即启动

chinesetraditional.DesktopIcon=建立桌面捷徑
chinesetraditional.AdditionalTasks=附加工作：
chinesetraditional.IconModels=模型資料夾
chinesetraditional.IconReadme=使用說明
chinesetraditional.IconUninstall=解除安裝
chinesetraditional.LaunchApp=立即啟動

english.DesktopIcon=Create a desktop shortcut
english.AdditionalTasks=Additional shortcuts:
english.IconModels=Models Folder
english.IconReadme=README
english.IconUninstall=Uninstall
english.LaunchApp=Launch

japanese.DesktopIcon=デスクトップにショートカットを作成
japanese.AdditionalTasks=追加タスク:
japanese.IconModels=モデルフォルダ
japanese.IconReadme=説明書
japanese.IconUninstall=アンインストール
japanese.LaunchApp=今すぐ起動

korean.DesktopIcon=바탕 화면 바로 가기 만들기
korean.AdditionalTasks=추가 작업:
korean.IconModels=모델 폴더
korean.IconReadme=사용 설명서
korean.IconUninstall=제거
korean.LaunchApp=지금 실행

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopIcon}"; GroupDescription: "{cm:AdditionalTasks}"; Flags: unchecked

[Files]
Source: "D:\QuickTrans-Dev\rust-gpui\target\release\QuickTrans.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "D:\QuickTrans-Dev\README.md"; DestDir: "{app}"; Flags: ignoreversion
; 精简 Vulkan 引擎装进 engine 目录（含 ggml-vulkan.dll 及全部 CPU 指令集兜底变体）
Source: "D:\QuickTrans-Dev\engine-vulkan\*"; DestDir: "{app}\engine"; Flags: ignoreversion recursesubdirs createallsubdirs
; 离线 PP-OCR ONNX Runtime 运行时库装进 ocr-engine 目录（由 QuickTrans.exe --ocr-worker 按需动态加载，零 .NET 依赖）
Source: "D:\QuickTrans-Dev\publish-ocr-engine\onnxruntime.dll"; DestDir: "{app}\ocr-engine"; Flags: ignoreversion
Source: "D:\QuickTrans-Dev\publish-ocr-engine\onnxruntime_providers_shared.dll"; DestDir: "{app}\ocr-engine"; Flags: ignoreversion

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
function GetLaunchParams(Param: String): String;
begin
  Result := '--install-lang=' + ActiveLanguage;
end;
