#import "menubar_internal.h"

VoidCallback g_on_rescan = NULL;
VoidCallback g_on_quit = NULL;
BoolCallback g_on_autochat_changed = NULL;
BoolCallback g_on_guard_changed = NULL;
BoolCallback g_on_lang_changed = NULL;
VoidCallback g_on_manual_clear = NULL;
StrCallback g_on_quick_chat = NULL;
VoidCallback g_on_open_rules = NULL;
static BOOL g_open_window_on_launch = YES;

static const UInt32 kHotKeyOverlayId = 1;
static const UInt32 kHotKeyClickThroughId = 2;
static const UInt32 kHotKeyHudId = 3;

NSString *const kLocalHelperURL = @"http://127.0.0.1:25625/helper";
NSString *const kTmoHelperURL = @"https://tmo.gg/g/ord/build-helper";
NSString *const kAutoChatPrefKey = @"ORDRHelperAutoChatEnabled";
NSString *const kGuardPrefKey = @"ORDRHelperGuardEnabled";
NSString *const kOverlayAlphaPrefKey = @"ORDRHelperOverlayAlpha";
NSString *const kOverlayFramePrefKey = @"ORDRHelperOverlayFrame";
NSString *const kOverlayHudFramePrefKey = @"ORDRHelperOverlayHudFrame";
NSString *const kOverlayHudModePrefKey = @"ORDRHelperOverlayHudMode";
NSString *const kQuickCmdsPrefKey = @"ORDRHelperQuickCommands";
NSString *const kAppSupportRelDir = @"Library/Application Support/ordr_helper_mac";
NSString *const kClearsRelPath = @"Library/Application Support/ordr_helper_mac/clears.json";
NSString *const kClearsArchiveRelPath = @"Library/Application Support/ordr_helper_mac/clears_archive.json";

OrdrMenuController *g_controller = nil;

static double load_saved_overlay_alpha(void) {
    NSUserDefaults *ud = [NSUserDefaults standardUserDefaults];
    if ([ud objectForKey:kOverlayAlphaPrefKey] == nil) {
        return 0.90;
    }
    double v = [ud doubleForKey:kOverlayAlphaPrefKey];
    if (v < 0.40) v = 0.40;
    if (v > 1.00) v = 1.00;
    return v;
}

static NSArray<NSString *> *default_quick_commands(void) {
    return @[ @"-시야 160", @"-시야 180", @"-조합", @"-save", @"-확률" ];
}

static NSArray<NSString *> *load_quick_commands(void) {
    NSArray *saved = [[NSUserDefaults standardUserDefaults] arrayForKey:kQuickCmdsPrefKey];
    if (saved && saved.count > 0) {
        NSMutableArray<NSString *> *clean = [NSMutableArray array];
        for (id item in saved) {
            if ([item isKindOfClass:[NSString class]]) {
                NSString *s = [(NSString *)item stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
                if (s.length > 0 && clean.count < 8) {
                    [clean addObject:s];
                }
            }
        }
        if (clean.count > 0) {
            return clean;
        }
    }
    return default_quick_commands();
}

// MARK: - Native Flipped Card Helpers

@implementation OrdrFlippedView
- (BOOL)isFlipped {
    return YES;
}
@end

NSTextField *make_label(NSRect frame, NSString *text, NSFont *font, NSColor *color) {
    NSTextField *tf = [[NSTextField alloc] initWithFrame:frame];
    tf.stringValue = text ?: @"";
    tf.font = font;
    tf.textColor = color;
    tf.bezeled = NO;
    tf.drawsBackground = NO;
    tf.editable = NO;
    tf.selectable = NO;
    tf.lineBreakMode = NSLineBreakByTruncatingTail;
    tf.usesSingleLineMode = YES;
    return tf;
}

NSView *make_card(NSRect frame) {
    NSBox *box = [[NSBox alloc] initWithFrame:frame];
    box.boxType = NSBoxCustom;
    box.titlePosition = NSNoTitle;
    box.cornerRadius = 10.0;
    box.borderWidth = 1.0;
    box.fillColor = [NSColor controlBackgroundColor];
    box.borderColor = [NSColor separatorColor];
    box.contentViewMargins = NSZeroSize;
    OrdrFlippedView *inner = [[OrdrFlippedView alloc] initWithFrame:NSMakeRect(0, 0, frame.size.width, frame.size.height)];
    box.contentView = inner;
    return box;
}

NSButton *make_button(NSRect frame, NSString *title, id target, SEL action) {
    NSButton *btn = [[NSButton alloc] initWithFrame:frame];
    btn.title = title;
    btn.bezelStyle = NSBezelStyleRounded;
    btn.controlSize = NSControlSizeRegular;
    btn.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
    btn.target = target;
    btn.action = action;
    return btn;
}

// MARK: - Main Controller (Menu Bar + Mini Status Window + On-Demand Overlay + Clear Stats Viewer)



static OSStatus carbon_hotkey_callback(EventHandlerCallRef nextHandler, EventRef theEvent, void *userData) {
    (void)nextHandler;
    (void)userData;
    EventHotKeyID hkID;
    OSStatus st = GetEventParameter(theEvent,
                                    kEventParamDirectObject,
                                    typeEventHotKeyID,
                                    NULL,
                                    sizeof(hkID),
                                    NULL,
                                    &hkID);
    if (st == noErr && g_controller) {
        UInt32 cid = hkID.id;
        dispatch_async(dispatch_get_main_queue(), ^{
            [g_controller handleHotKeyId:cid];
        });
    }
    return noErr;
}

@implementation OrdrMenuController

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    self.overlayAlpha = load_saved_overlay_alpha();
    self.overlayClickThrough = NO;
    self.overlayHudMode = [[NSUserDefaults standardUserDefaults] boolForKey:kOverlayHudModePrefKey];
    self.overlaySwitchingMode = NO;
    self.quickCommands = load_quick_commands();
    self.clearRows = @[];

    [self buildStatusBarMenu];
    [self buildMiniWindow];
    [self registerGlobalHotKeys];

    BOOL savedAuto = [[NSUserDefaults standardUserDefaults] boolForKey:kAutoChatPrefKey];
    [self applyAutoChatState:savedAuto notifyRust:YES];

    NSUserDefaults *ud = [NSUserDefaults standardUserDefaults];
    BOOL savedGuard = ([ud objectForKey:kGuardPrefKey] == nil) ? YES : [ud boolForKey:kGuardPrefKey];
    [self applyGuardState:savedGuard notifyRust:YES];

    if (g_on_lang_changed) {
        g_on_lang_changed((int32_t)ordr_current_lang());
    }

    // Re-register (and migrate a legacy ~/Library/LaunchAgents entry) without prompting.
    BOOL loginOn = is_login_item_installed();
    if (loginOn) {
        set_login_item_enabled(YES, NO);
    }
    [self applyLoginItemState:is_login_item_installed()];
    [self syncOverlayControls];
    [self rebuildQuickCommandButtons];

    if (g_open_window_on_launch) {
        [self showWindow:nil];
    }
}

- (void)registerGlobalHotKeys {
    EventTypeSpec eventType;
    eventType.eventClass = kEventClassKeyboard;
    eventType.eventKind = kEventHotKeyPressed;

    EventHandlerRef handler = NULL;
    if (InstallApplicationEventHandler(&carbon_hotkey_callback, 1, &eventType, NULL, &handler) == noErr) {
        self.hotKeyHandler = handler;

        // Option+Cmd+O -> Toggle Overlay
        EventHotKeyID id1 = { 'ORDR', kHotKeyOverlayId };
        EventHotKeyRef ref1 = NULL;
        if (RegisterEventHotKey((UInt32)kVK_ANSI_O, (UInt32)(cmdKey | optionKey), id1, GetApplicationEventTarget(), 0, &ref1) == noErr) {
            self.hotKeyOverlayRef = ref1;
        }

        // Option+Cmd+T -> Toggle Overlay Click-Through
        EventHotKeyID id2 = { 'ORDR', kHotKeyClickThroughId };
        EventHotKeyRef ref2 = NULL;
        if (RegisterEventHotKey((UInt32)kVK_ANSI_T, (UInt32)(cmdKey | optionKey), id2, GetApplicationEventTarget(), 0, &ref2) == noErr) {
            self.hotKeyClickThroughRef = ref2;
        }

        // Option+Cmd+G -> Toggle Compact HUD Overlay (isolated so O/T remain active even if G conflicts)
        EventHotKeyID id3 = { 'ORDR', kHotKeyHudId };
        EventHotKeyRef ref3 = NULL;
        if (RegisterEventHotKey((UInt32)kVK_ANSI_G, (UInt32)(cmdKey | optionKey), id3, GetApplicationEventTarget(), 0, &ref3) == noErr) {
            self.hotKeyHudRef = ref3;
        }
    }
}

- (void)unregisterGlobalHotKeys {
    if (self.hotKeyOverlayRef) {
        UnregisterEventHotKey(self.hotKeyOverlayRef);
        self.hotKeyOverlayRef = NULL;
    }
    if (self.hotKeyClickThroughRef) {
        UnregisterEventHotKey(self.hotKeyClickThroughRef);
        self.hotKeyClickThroughRef = NULL;
    }
    if (self.hotKeyHudRef) {
        UnregisterEventHotKey(self.hotKeyHudRef);
        self.hotKeyHudRef = NULL;
    }
    if (self.hotKeyHandler) {
        RemoveEventHandler(self.hotKeyHandler);
        self.hotKeyHandler = NULL;
    }
}

- (void)handleHotKeyId:(UInt32)hkId {
    if (hkId == kHotKeyOverlayId) {
        [self toggleOverlay:nil];
    } else if (hkId == kHotKeyClickThroughId) {
        if (!self.overlayPanel) {
            [self openOverlay];
        }
        [self toggleOverlayClickThrough:nil];
    } else if (hkId == kHotKeyHudId) {
        [self toggleOverlayHudMode:nil];
    }
}

- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag {
    [self showWindow:nil];
    return YES;
}

- (BOOL)windowShouldClose:(NSWindow *)sender {
    if (sender == self.overlayPanel) {
        [self destroyOverlay];
        return NO;
    }
    [sender orderOut:nil];
    return NO;
}

- (void)windowDidMove:(NSNotification *)notification {
    if (notification.object == self.overlayPanel && self.overlayPanel && !self.overlaySwitchingMode) {
        [self saveCurrentOverlayFrame];
    }
}

- (void)windowDidResize:(NSNotification *)notification {
    if (notification.object == self.overlayPanel && self.overlayPanel && !self.overlaySwitchingMode) {
        [self saveCurrentOverlayFrame];
        if (!self.overlayHudMode && self.overlayQuickBarContainer) {
            [self populateQuickButtonsInContainer:self.overlayQuickBarContainer height:24.0];
        }
    }
}

- (void)buildStatusBarMenu {
    if (!self.statusItem) {
        self.statusItem = [[NSStatusBar systemStatusBar] statusItemWithLength:NSVariableStatusItemLength];
        if (self.statusItem.button) {
            self.statusItem.button.title = @"○ ORDR";
        }
    }

    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"ordr_helper_mac"];

    NSMenuItem *openWindowItem = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"상태 창 열기", @"Open Status Window", @"ステータスウィンドウを開く", @"打开状态窗口")
                                                            action:@selector(showWindow:)
                                                     keyEquivalent:@"w"];
    openWindowItem.target = self;
    [menu addItem:openWindowItem];

    self.overlayToggleMenuItem = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"오버레이 열기 (⌥⌘O)", @"Open Overlay (⌥⌘O)", @"オーバーレイを開く (⌥⌘O)", @"打开悬浮窗 (⌥⌘O)")
                                                            action:@selector(toggleOverlay:)
                                                     keyEquivalent:@""];
    self.overlayToggleMenuItem.target = self;
    [menu addItem:self.overlayToggleMenuItem];

    self.overlayHudMenuItem = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"컴팩트 HUD 모드 (⌥⌘G)", @"Compact HUD Mode (⌥⌘G)", @"コンパクトHUD (⌥⌘G)", @"迷你 HUD 模式 (⌥⌘G)")
                                                         action:@selector(toggleOverlayHudMode:)
                                                  keyEquivalent:@""];
    self.overlayHudMenuItem.target = self;
    [menu addItem:self.overlayHudMenuItem];

    self.overlayClickThroughMenuItem = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"오버레이 클릭 투과 (OFF · ⌥⌘T)", @"Overlay Click-Through (OFF · ⌥⌘T)", @"クリック透過 (OFF · ⌥⌘T)", @"悬浮窗鼠标穿透 (关 · ⌥⌘T)")
                                                                  action:@selector(toggleOverlayClickThrough:)
                                                           keyEquivalent:@""];
    self.overlayClickThroughMenuItem.target = self;
    [menu addItem:self.overlayClickThroughMenuItem];

    [menu addItem:[NSMenuItem separatorItem]];

    self.stateLine = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"Warcraft III 대기 중 (실행 시 자동 연동)", @"Waiting for Warcraft III", @"Warcraft III 待機中 (起動時に自動連携)", @"等待魔兽争霸 III（启动后自动联动）") action:nil keyEquivalent:@""];
    self.stateLine.enabled = NO;
    [menu addItem:self.stateLine];

    self.extraLine = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"특수 감지(오로성·어빌리티·밴): 없음", @"Special detection: None", @"特殊検知: なし", @"特殊检测：无") action:nil keyEquivalent:@""];
    self.extraLine.enabled = NO;
    [menu addItem:self.extraLine];

    self.clearsLine = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"클리어 기록: 0회", @"Clears: 0", @"クリア履歴: 0回", @"通关记录：0次") action:nil keyEquivalent:@""];
    self.clearsLine.enabled = NO;
    [menu addItem:self.clearsLine];

    self.savesLine = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"세이브 백업: 확인 중…", @"Save backups: checking…", @"セーブ保存: 確認中…", @"存档备份：检查中…") action:nil keyEquivalent:@""];
    self.savesLine.enabled = NO;
    [menu addItem:self.savesLine];

    self.postchatLine = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"최근 ⚒ 명령어: 없음", @"Last ⚒ command: None", @"直近 ⚒ コマンド: なし", @"最近 ⚒ 指令：无") action:nil keyEquivalent:@""];
    self.postchatLine.enabled = NO;
    [menu addItem:self.postchatLine];

    self.serverLine = [[NSMenuItem alloc] initWithTitle:@"http://127.0.0.1:25625/helper" action:nil keyEquivalent:@""];
    self.serverLine.enabled = NO;
    [menu addItem:self.serverLine];

    self.offsetLine = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"동적 오프셋: WC3 실행 시 자동 스캔", @"Offsets: auto-scanned on launch", @"オフセット: 起動時に自動スキャン", @"偏移：启动游戏后自动扫描") action:nil keyEquivalent:@""];
    self.offsetLine.enabled = NO;
    [menu addItem:self.offsetLine];

    [menu addItem:[NSMenuItem separatorItem]];

    NSMenuItem *openWeb = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"로컬 조합도우미 열기 (브라우저)", @"Open Mix Helper (Browser)", @"組み合わせヘルパーを開く (ブラウザ)", @"在浏览器中打开合成助手")
                                                     action:@selector(openLocalHelper:)
                                              keyEquivalent:@"o"];
    openWeb.target = self;
    [menu addItem:openWeb];

    NSMenuItem *openTmoWeb = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"TMO.GG 웹 열기 (외부 호환)", @"Open TMO.GG Web (Compat)", @"TMO.GG ウェブを開く (互換)", @"打开 TMO.GG 网页（兼容）")
                                                        action:@selector(openTmoHelper:)
                                                 keyEquivalent:@""];
    openTmoWeb.target = self;
    [menu addItem:openTmoWeb];

    NSMenuItem *openClears = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"클리어 기록 & 통계 보기", @"Clear History & Stats", @"クリア履歴 & 統計", @"通关记录与统计")
                                                        action:@selector(showClearsWindow:)
                                                 keyEquivalent:@"l"];
    openClears.target = self;
    [menu addItem:openClears];

    NSMenuItem *manualClear = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"현재 판 클리어 수동 저장", @"Save Current Match Manually", @"現在の試合を手動保存", @"手动保存当前对局")
                                                         action:@selector(triggerManualClear:)
                                                  keyEquivalent:@"s"];
    manualClear.target = self;
    [menu addItem:manualClear];

    NSMenuItem *openSaves = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"세이브 · 백업 관리…", @"Save Backup Manager…", @"セーブ・バックアップ管理…", @"存档与备份管理…")
                                                       action:@selector(showSavesWindow:)
                                                keyEquivalent:@"b"];
    openSaves.target = self;
    [menu addItem:openSaves];

    NSMenuItem *backupSaves = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"세이브 지금 백업", @"Back Up Saves Now", @"セーブを今すぐバックアップ", @"立即备份存档")
                                                         action:@selector(backupSavesNow:)
                                                  keyEquivalent:@""];
    backupSaves.target = self;
    [menu addItem:backupSaves];

    NSMenuItem *openRules = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"애드온 규칙 편집 (addon_rules.json)", @"Edit Addon Rules (addon_rules.json)", @"アドオンルール編集 (addon_rules.json)", @"编辑规则文件 (addon_rules.json)")
                                                       action:@selector(triggerOpenRules:)
                                                keyEquivalent:@""];
    openRules.target = self;
    [menu addItem:openRules];

    NSMenuItem *openMapDir = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"워크래프트3 맵 폴더 열기", @"Open Warcraft III Maps Folder", @"Warcraft III マップフォルダを開く", @"打开魔兽争霸 III 地图文件夹")
                                                        action:@selector(openMapsFolder:)
                                                 keyEquivalent:@""];
    openMapDir.target = self;
    [menu addItem:openMapDir];

    NSMenuItem *openCacheDir = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"추출된 맵 데이터 폴더 열기", @"Open Extracted Map Cache", @"抽出済みマップデータを開く", @"打开已提取的地图缓存")
                                                          action:@selector(openMapCacheFolder:)
                                                   keyEquivalent:@""];
    openCacheDir.target = self;
    [menu addItem:openCacheDir];

    [menu addItem:[NSMenuItem separatorItem]];

    self.autoChatItem = [[NSMenuItem alloc] initWithTitle:@""
                                                   action:@selector(toggleAutoChat:)
                                            keyEquivalent:@""];
    self.autoChatItem.target = self;
    [menu addItem:self.autoChatItem];

    NSMenuItem *openAxItem = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"손쉬운 사용 권한 설정 열기…", @"Open Accessibility Settings…", @"アクセシビリティ設定を開く…", @"打开辅助功能权限设置…")
                                                        action:@selector(openAccessibilitySettings:)
                                                 keyEquivalent:@""];
    openAxItem.target = self;
    [menu addItem:openAxItem];

    self.guardItem = [[NSMenuItem alloc] initWithTitle:@""
                                                action:@selector(toggleGuard:)
                                         keyEquivalent:@""];
    self.guardItem.target = self;
    [menu addItem:self.guardItem];

    self.loginItem = [[NSMenuItem alloc] initWithTitle:@""
                                                action:@selector(toggleLoginItem:)
                                         keyEquivalent:@""];
    self.loginItem.target = self;
    [menu addItem:self.loginItem];

    // Language submenu (Auto macOS + KO / EN / JA / ZH)
    self.langMenuItem = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"언어 / Language", @"Language / 언어", @"言語 / Language", @"语言 / Language")
                                                   action:nil
                                            keyEquivalent:@""];
    NSMenu *langSub = [[NSMenu alloc] initWithTitle:@"Language"];
    NSArray<NSArray<NSString *> *> *langSpecs = @[
        @[ @"auto", ordr_tr(@"자동 (macOS 설정)", @"Auto (macOS System)", @"自動 (macOS設定)", @"自动（跟随 macOS）") ],
        @[ @"ko",   @"한국어 (Korean)" ],
        @[ @"en",   @"English" ],
        @[ @"ja",   @"日本語 (Japanese)" ],
        @[ @"zh",   @"简体中文 (Chinese)" ],
    ];
    NSString *curPref = ordr_saved_lang_pref();
    NSMutableArray<NSMenuItem *> *langItems = [NSMutableArray array];
    for (NSArray<NSString *> *sp in langSpecs) {
        NSMenuItem *it = [[NSMenuItem alloc] initWithTitle:sp[1]
                                                    action:@selector(selectLanguageFromMenu:)
                                             keyEquivalent:@""];
        it.target = self;
        it.representedObject = sp[0];
        it.state = [curPref isEqualToString:sp[0]] ? NSControlStateValueOn : NSControlStateValueOff;
        [langSub addItem:it];
        [langItems addObject:it];
    }
    self.langOptionItems = langItems;
    self.langMenuItem.submenu = langSub;
    [menu addItem:self.langMenuItem];

    NSMenuItem *rescanItem = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"동적 오프셋 · 규칙 재스캔", @"Rescan Offsets & Rules", @"オフセット・ルール再スキャン", @"重新扫描偏移与规则")
                                                        action:@selector(triggerRescan:)
                                                 keyEquivalent:@"r"];
    rescanItem.target = self;
    [menu addItem:rescanItem];

    [menu addItem:[NSMenuItem separatorItem]];

    NSMenuItem *quitItem = [[NSMenuItem alloc] initWithTitle:ordr_tr(@"ordr_helper_mac 완전 종료", @"Quit ordr_helper_mac", @"ordr_helper_mac を終了", @"退出 ordr_helper_mac")
                                                      action:@selector(quitApp:)
                                               keyEquivalent:@"q"];
    quitItem.target = self;
    [menu addItem:quitItem];

    self.statusItem.menu = menu;
}

- (void)buildMiniWindow {
    NSRect frame = NSMakeRect(0, 0, 412, 648);
    NSWindow *win = self.panelWindow;
    if (!win) {
        NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable;
        win = [[NSWindow alloc] initWithContentRect:frame
                                          styleMask:style
                                            backing:NSBackingStoreBuffered
                                              defer:NO];
        win.title = @"ordr_helper_mac";
        win.releasedWhenClosed = NO;
        win.delegate = self;
        [win center];
    }

    OrdrFlippedView *root = [[OrdrFlippedView alloc] initWithFrame:frame];
    win.contentView = root;

    // Header
    self.winDotLabel = make_label(NSMakeRect(16, 15, 16, 22),
                                  @"●",
                                  [NSFont systemFontOfSize:13.0],
                                  [NSColor systemGrayColor]);
    [root addSubview:self.winDotLabel];

    NSTextField *titleLbl = make_label(NSMakeRect(34, 14, 175, 24),
                                       @"ordr_helper_mac",
                                       [NSFont systemFontOfSize:15.0 weight:NSFontWeightBold],
                                       [NSColor labelColor]);
    [root addSubview:titleLbl];

    self.winBadgeLabel = make_label(NSMakeRect(220, 17, 128, 18),
                                    ordr_tr(@"대기 중", @"Waiting", @"待機中", @"等待中"),
                                    [NSFont systemFontOfSize:11.5 weight:NSFontWeightSemibold],
                                    [NSColor secondaryLabelColor]);
    self.winBadgeLabel.alignment = NSTextAlignmentRight;
    [root addSubview:self.winBadgeLabel];

    NSTextField *verLbl = make_label(NSMakeRect(352, 17, 44, 18),
                                     @"v" ORDR_VERSION,
                                     [NSFont systemFontOfSize:11.0],
                                     [NSColor tertiaryLabelColor]);
    verLbl.alignment = NSTextAlignmentRight;
    [root addSubview:verLbl];

    // Card 1: Live WC3 status
    NSView *card1 = make_card(NSMakeRect(16, 46, 380, 102));
    NSView *c1 = ((NSBox *)card1).contentView;
    self.winStateLabel = make_label(NSMakeRect(12, 10, 356, 20),
                                    ordr_tr(@"Warcraft III 대기 중 (실행 시 자동 연동)", @"Waiting for Warcraft III", @"Warcraft III 待機中 (起動時に自動連携)", @"等待魔兽争霸 III（启动后自动联动）"),
                                    [NSFont systemFontOfSize:12.5 weight:NSFontWeightSemibold],
                                    [NSColor labelColor]);
    self.winExtraLabel = make_label(NSMakeRect(12, 33, 356, 18),
                                    ordr_tr(@"특수 감지: 없음", @"Special detection: None", @"特殊検知: なし", @"特殊检测：无"),
                                    [NSFont systemFontOfSize:11.5],
                                    [NSColor secondaryLabelColor]);
    self.winServerLabel = make_label(NSMakeRect(12, 54, 356, 18),
                                     @"http://127.0.0.1:25625/helper",
                                     [NSFont systemFontOfSize:11.5],
                                     [NSColor secondaryLabelColor]);
    self.winOffsetLabel = make_label(NSMakeRect(12, 76, 356, 16),
                                     ordr_tr(@"동적 오프셋: WC3 실행 시 자동 스캔", @"Offsets: auto-scanned when WC3 runs", @"オフセット: WC3起動時に自動スキャン", @"偏移：启动魔兽后自动扫描"),
                                     [NSFont monospacedSystemFontOfSize:10.5 weight:NSFontWeightRegular],
                                     [NSColor tertiaryLabelColor]);
    [c1 addSubview:self.winStateLabel];
    [c1 addSubview:self.winExtraLabel];
    [c1 addSubview:self.winServerLabel];
    [c1 addSubview:self.winOffsetLabel];
    [root addSubview:card1];

    // Action Row: On-Demand Overlay (⌥⌘O) + Compact HUD (⌥⌘G) + Browser Open
    self.winOverlayBtn = make_button(NSMakeRect(16, 156, 142, 34),
                                     ordr_tr(@"오버레이 (⌥⌘O)", @"Overlay (⌥⌘O)", @"オーバーレイ", @"悬浮窗 (⌥⌘O)"),
                                     self,
                                     @selector(toggleOverlay:));
    self.winOverlayBtn.controlSize = NSControlSizeLarge;
    self.winOverlayBtn.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightSemibold];
    self.winOverlayBtn.bezelColor = [NSColor controlAccentColor];
    [root addSubview:self.winOverlayBtn];

    self.winHudBtn = make_button(NSMakeRect(164, 156, 108, 34),
                                 ordr_tr(@"HUD (⌥⌘G)", @"HUD (⌥⌘G)", @"HUD (⌥⌘G)", @"HUD (⌥⌘G)"),
                                 self,
                                 @selector(toggleOverlayHudMode:));
    self.winHudBtn.controlSize = NSControlSizeLarge;
    self.winHudBtn.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightSemibold];
    [root addSubview:self.winHudBtn];

    NSButton *openWebBtn = make_button(NSMakeRect(278, 156, 118, 34),
                                       ordr_tr(@"브라우저 열기", @"Browser", @"ブラウザ", @"浏览器打开"),
                                       self,
                                       @selector(openLocalHelper:));
    openWebBtn.controlSize = NSControlSizeLarge;
    openWebBtn.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
    [root addSubview:openWebBtn];

    // Overlay Quick Controls (Opacity + Click-through ⌥⌘T)
    NSView *cardOv = make_card(NSMakeRect(16, 198, 380, 42));
    NSView *cOv = ((NSBox *)cardOv).contentView;

    NSTextField *alphaTitle = make_label(NSMakeRect(12, 12, 48, 18),
                                         ordr_tr(@"투명도", @"Opacity", @"透明度", @"透明度"),
                                         [NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium],
                                         [NSColor secondaryLabelColor]);
    [cOv addSubview:alphaTitle];

    self.winOverlayAlphaSlider = [[NSSlider alloc] initWithFrame:NSMakeRect(62, 10, 118, 22)];
    self.winOverlayAlphaSlider.minValue = 0.40;
    self.winOverlayAlphaSlider.maxValue = 1.00;
    self.winOverlayAlphaSlider.doubleValue = self.overlayAlpha;
    self.winOverlayAlphaSlider.continuous = YES;
    self.winOverlayAlphaSlider.target = self;
    self.winOverlayAlphaSlider.action = @selector(overlayAlphaChanged:);
    [cOv addSubview:self.winOverlayAlphaSlider];

    self.winOverlayAlphaLabel = make_label(NSMakeRect(184, 12, 36, 18),
                                           [NSString stringWithFormat:@"%d%%", (int)llround(self.overlayAlpha * 100.0)],
                                           [NSFont monospacedDigitSystemFontOfSize:11.5 weight:NSFontWeightMedium],
                                           [NSColor secondaryLabelColor]);
    [cOv addSubview:self.winOverlayAlphaLabel];

    self.winOverlayClickThroughCheck = [[NSButton alloc] initWithFrame:NSMakeRect(224, 11, 148, 20)];
    [self.winOverlayClickThroughCheck setButtonType:NSButtonTypeSwitch];
    self.winOverlayClickThroughCheck.title = ordr_tr(@"클릭 투과 (⌥⌘T)", @"Pass-Through (⌥⌘T)", @"クリック透過 (⌥⌘T)", @"鼠标穿透 (⌥⌘T)");
    self.winOverlayClickThroughCheck.font = [NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium];
    self.winOverlayClickThroughCheck.target = self;
    self.winOverlayClickThroughCheck.action = @selector(toggleOverlayClickThroughFromWindow:);
    [cOv addSubview:self.winOverlayClickThroughCheck];
    [root addSubview:cardOv];

    // Quick Chat Commands Card
    NSView *cardQuick = make_card(NSMakeRect(16, 248, 380, 58));
    NSView *cQ = ((NSBox *)cardQuick).contentView;

    NSTextField *qTitle = make_label(NSMakeRect(12, 7, 290, 16),
                                     ordr_tr(@"자주 쓰는 원랜디 퀵 명령어 (1클릭 복사/자동입력)",
                                             @"Quick Chat Commands (1-click copy / auto-type)",
                                             @"クイックコマンド (ワンクリックコピー・自動入力)",
                                             @"常用快捷指令（一键复制 / 自动输入）"),
                                     [NSFont systemFontOfSize:11.0 weight:NSFontWeightMedium],
                                     [NSColor secondaryLabelColor]);
    [cQ addSubview:qTitle];

    NSButton *editQuickBtn = make_button(NSMakeRect(316, 5, 52, 20),
                                         ordr_tr(@"편집", @"Edit", @"編集", @"编辑"),
                                         self,
                                         @selector(editQuickCommands:));
    editQuickBtn.controlSize = NSControlSizeMini;
    editQuickBtn.font = [NSFont systemFontOfSize:10.5 weight:NSFontWeightMedium];
    [cQ addSubview:editQuickBtn];

    self.winQuickBarContainer = [[OrdrFlippedView alloc] initWithFrame:NSMakeRect(10, 27, 360, 25)];
    [cQ addSubview:self.winQuickBarContainer];
    [root addSubview:cardQuick];

    // Card 2: Settings, Anti-Disconnect Guard & ⚒ PostChat
    NSView *card2 = make_card(NSMakeRect(16, 314, 380, 128));
    NSView *c2 = ((NSBox *)card2).contentView;

    self.winAutoChatCheck = [[NSButton alloc] initWithFrame:NSMakeRect(12, 10, 256, 20)];
    [self.winAutoChatCheck setButtonType:NSButtonTypeSwitch];
    self.winAutoChatCheck.title = ordr_tr(@"⚒ 채팅 자동 입력", @"⚒ Auto Chat Input", @"⚒ チャット自動入力", @"⚒ 聊天自动输入");
    self.winAutoChatCheck.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    self.winAutoChatCheck.target = self;
    self.winAutoChatCheck.action = @selector(toggleAutoChatFromWindow:);
    [c2 addSubview:self.winAutoChatCheck];

    NSButton *axBtn = make_button(NSMakeRect(276, 8, 92, 24),
                                  ordr_tr(@"권한 설정", @"Permissions", @"権限設定", @"权限设置"),
                                  self,
                                  @selector(openAccessibilitySettings:));
    axBtn.controlSize = NSControlSizeSmall;
    axBtn.font = [NSFont systemFontOfSize:11.0 weight:NSFontWeightMedium];
    [c2 addSubview:axBtn];

    self.winAutoChatSubLabel = make_label(NSMakeRect(30, 32, 338, 16),
                                          @"",
                                          [NSFont systemFontOfSize:11.0],
                                          [NSColor secondaryLabelColor]);
    [c2 addSubview:self.winAutoChatSubLabel];

    self.winPostchatLabel = make_label(NSMakeRect(12, 50, 356, 16),
                                       ordr_tr(@"최근 ⚒ 명령어: 없음", @"Last ⚒ command: None", @"直近 ⚒ コマンド: なし", @"最近 ⚒ 指令：无"),
                                       [NSFont systemFontOfSize:11.0],
                                       [NSColor tertiaryLabelColor]);
    [c2 addSubview:self.winPostchatLabel];

    self.winGuardCheck = [[NSButton alloc] initWithFrame:NSMakeRect(12, 72, 356, 20)];
    [self.winGuardCheck setButtonType:NSButtonTypeSwitch];
    self.winGuardCheck.title = ordr_tr(@"🛡 페이탈 · 연결 끊김 방지 (게임 중 절전 차단 · 메모리 감시)",
                                       @"🛡 Anti-Fatal & Anti-Disconnect Guard (Keep-Awake · RAM)",
                                       @"🛡 フェイタル・切断防止 (スリープ防止・メモリ監視)",
                                       @"🛡 防崩溃与防断线保护（防休眠 · 内存监控）");
    self.winGuardCheck.font = [NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium];
    self.winGuardCheck.target = self;
    self.winGuardCheck.action = @selector(toggleGuardFromWindow:);
    [c2 addSubview:self.winGuardCheck];

    self.winLoginCheck = [[NSButton alloc] initWithFrame:NSMakeRect(12, 98, 356, 20)];
    [self.winLoginCheck setButtonType:NSButtonTypeSwitch];
    self.winLoginCheck.title = ordr_tr(@"Mac 로그인 시 자동 실행 (메뉴바 백그라운드)",
                                       @"Launch at Mac Login (Menu Bar Background)",
                                       @"Mac ログイン時に自動起動 (メニューバー常駐)",
                                       @"Mac 开机自动启动（菜单栏后台）");
    self.winLoginCheck.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
    self.winLoginCheck.target = self;
    self.winLoginCheck.action = @selector(toggleLoginItemFromWindow:);
    [c2 addSubview:self.winLoginCheck];
    [root addSubview:card2];

    // Save Backup Card
    NSView *cardSaves = make_card(NSMakeRect(16, 450, 380, 66));
    NSView *cS = ((NSBox *)cardSaves).contentView;
    self.winSavesLabel = make_label(NSMakeRect(12, 10, 356, 18),
                                    ordr_tr(@"세이브 백업: 확인 중…", @"Save backups: checking…", @"セーブ保存: 確認中…", @"存档备份：检查中…"),
                                    [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium],
                                    [NSColor labelColor]);
    [cS addSubview:self.winSavesLabel];

    NSButton *openSavesBtn = make_button(NSMakeRect(12, 34, 174, 24),
                                         ordr_tr(@"세이브 · 백업 관리", @"Manage Backups", @"バックアップ管理", @"存档与备份管理"),
                                         self,
                                         @selector(showSavesWindow:));
    openSavesBtn.controlSize = NSControlSizeSmall;
    [cS addSubview:openSavesBtn];

    NSButton *backupNowBtn = make_button(NSMakeRect(194, 34, 174, 24),
                                         ordr_tr(@"지금 백업", @"Back Up Now", @"今すぐ保存", @"立即备份"),
                                         self,
                                         @selector(backupSavesNow:));
    backupNowBtn.controlSize = NSControlSizeSmall;
    [cS addSubview:backupNowBtn];
    [root addSubview:cardSaves];

    // Card 3: Clears log & Stats Viewer
    NSView *card3 = make_card(NSMakeRect(16, 524, 380, 66));
    NSView *c3 = ((NSBox *)card3).contentView;

    self.winClearsLabel = make_label(NSMakeRect(12, 10, 356, 18),
                                     ordr_tr(@"클리어 기록: 0회 (승리·세이브 자동 저장)", @"Clears: 0 (auto-saved on victory)", @"クリア履歴: 0回 (勝利時に自動保存)", @"通关记录：0次（胜利自动保存）"),
                                     [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium],
                                     [NSColor labelColor]);
    [c3 addSubview:self.winClearsLabel];

    NSButton *openClearsBtn = make_button(NSMakeRect(12, 34, 174, 24),
                                          ordr_tr(@"기록 · 통계 보기", @"History & Stats", @"履歴・統計", @"记录与统计"),
                                          self,
                                          @selector(showClearsWindow:));
    openClearsBtn.controlSize = NSControlSizeSmall;
    [c3 addSubview:openClearsBtn];

    NSButton *saveClearBtn = make_button(NSMakeRect(194, 34, 174, 24),
                                         ordr_tr(@"현재 판 수동 저장", @"Save Current Match", @"現在の試合を保存", @"手动保存本局"),
                                         self,
                                         @selector(triggerManualClear:));
    saveClearBtn.controlSize = NSControlSizeSmall;
    [c3 addSubview:saveClearBtn];
    [root addSubview:card3];

    // Footer buttons
    NSButton *rulesBtn = make_button(NSMakeRect(16, 602, 92, 24),
                                     ordr_tr(@"규칙 설정", @"Rules", @"ルール設定", @"规则设置"),
                                     self,
                                     @selector(triggerOpenRules:));
    rulesBtn.controlSize = NSControlSizeSmall;
    [root addSubview:rulesBtn];

    NSButton *mapDirBtn = make_button(NSMakeRect(114, 602, 88, 24),
                                      ordr_tr(@"맵 폴더", @"Maps", @"マップ", @"地图文件夹"),
                                      self,
                                      @selector(openMapsFolder:));
    mapDirBtn.controlSize = NSControlSizeSmall;
    [root addSubview:mapDirBtn];

    NSButton *rescanBtn = make_button(NSMakeRect(208, 602, 92, 24),
                                      ordr_tr(@"재스캔", @"Rescan", @"再スキャン", @"重新扫描"),
                                      self,
                                      @selector(triggerRescan:));
    rescanBtn.controlSize = NSControlSizeSmall;
    [root addSubview:rescanBtn];

    NSButton *quitBtn = make_button(NSMakeRect(314, 602, 82, 24),
                                    ordr_tr(@"완전 종료", @"Quit", @"終了", @"退出"),
                                    self,
                                    @selector(quitApp:));
    quitBtn.controlSize = NSControlSizeSmall;
    [root addSubview:quitBtn];

    self.panelWindow = win;
    // The status line is only sent when it changes, so freshly built controls take the last one.
    [self applySavesSummary:self.savesSummary warning:self.savesSummaryWarning];
}

// MARK: - Quick Commands Bar Helpers

- (void)populateQuickButtonsInContainer:(NSView *)container height:(CGFloat)h {
    if (!container) return;
    for (NSView *sub in [container.subviews copy]) {
        [sub removeFromSuperview];
    }
    NSUInteger count = self.quickCommands.count;
    if (count == 0) return;

    CGFloat totalW = container.bounds.size.width;
    CGFloat gap = 4.0;
    CGFloat btnW = floor((totalW - gap * (CGFloat)(count - 1)) / (CGFloat)count);
    if (btnW < 42.0) btnW = 42.0;

    for (NSUInteger i = 0; i < count; i++) {
        NSString *cmd = self.quickCommands[i];
        CGFloat x = (CGFloat)i * (btnW + gap);
        if (x + 36.0 > totalW) break;
        CGFloat w = MIN(btnW, totalW - x);
        NSButton *btn = make_button(NSMakeRect(x, 1, w, h - 2), cmd, self, @selector(quickCommandClicked:));
        btn.controlSize = NSControlSizeMini;
        btn.font = [NSFont systemFontOfSize:10.5 weight:NSFontWeightMedium];
        btn.toolTip = [NSString stringWithFormat:@"클릭: '%@' 복사 / 자동 입력", cmd];
        [container addSubview:btn];
    }
}

- (void)rebuildQuickCommandButtons {
    [self populateQuickButtonsInContainer:self.winQuickBarContainer height:24.0];
    [self populateQuickButtonsInContainer:self.overlayQuickBarContainer height:24.0];
}

- (void)quickCommandClicked:(id)sender {
    NSButton *btn = (NSButton *)sender;
    NSString *cmd = btn.title;
    if (cmd.length > 0 && g_on_quick_chat) {
        g_on_quick_chat([cmd UTF8String]);
    }
}

- (void)editQuickCommands:(id)sender {
    NSAlert *alert = [[NSAlert alloc] init];
    alert.messageText = @"원랜디 퀵 명령어 편집";
    alert.informativeText = @"쉼표(,)로 구분해 최대 8개까지 입력할 수 있습니다.\n예: -시야 160, -시야 180, -조합, -save, -확률";
    [alert addButtonWithTitle:@"저장"];
    [alert addButtonWithTitle:@"기본값 복원"];
    [alert addButtonWithTitle:@"취소"];

    NSTextField *input = [[NSTextField alloc] initWithFrame:NSMakeRect(0, 0, 320, 26)];
    input.stringValue = [self.quickCommands componentsJoinedByString:@", "];
    alert.accessoryView = input;

    [NSApp activate];
    NSModalResponse resp = [alert runModal];
    if (resp == NSAlertFirstButtonReturn) {
        NSArray<NSString *> *parts = [input.stringValue componentsSeparatedByString:@","];
        NSMutableArray<NSString *> *next = [NSMutableArray array];
        for (NSString *raw in parts) {
            NSString *s = [raw stringByTrimmingCharactersInSet:[NSCharacterSet whitespaceAndNewlineCharacterSet]];
            if (s.length > 0 && next.count < 8) {
                [next addObject:s];
            }
        }
        if (next.count > 0) {
            self.quickCommands = next;
            [[NSUserDefaults standardUserDefaults] setObject:next forKey:kQuickCmdsPrefKey];
            [self rebuildQuickCommandButtons];
        }
    } else if (resp == NSAlertSecondButtonReturn) {
        self.quickCommands = default_quick_commands();
        [[NSUserDefaults standardUserDefaults] removeObjectForKey:kQuickCmdsPrefKey];
        [self rebuildQuickCommandButtons];
    }
}

// MARK: - Window & Settings Actions

- (void)showWindow:(id)sender {
    if (!self.panelWindow) return;
    [self.panelWindow makeKeyAndOrderFront:nil];
    [NSApp activate];
}

- (void)applyAutoChatState:(BOOL)enabled notifyRust:(BOOL)notify {
    BOOL trusted = AXIsProcessTrusted();
    NSControlStateValue st = enabled ? NSControlStateValueOn : NSControlStateValueOff;
    self.autoChatItem.state = st;
    self.winAutoChatCheck.state = st;

    if (enabled && trusted) {
        self.autoChatItem.title = ordr_tr(@"⚒ 채팅 자동 입력 (ON · 권한 허용됨)", @"⚒ Auto Chat Input (ON · Permitted)", @"⚒ チャット自動入力 (ON · 許可済)", @"⚒ 聊天自动输入 (开 · 已授权)");
        self.winAutoChatSubLabel.stringValue = ordr_tr(@"ON · 손쉬운 사용 권한 허용됨 (워3 자동 입력)", @"ON · Accessibility granted (auto-types in WC3)", @"ON · アクセシビリティ許可済 (WC3へ自動入力)", @"开 · 已授予辅助功能权限（自动输入到魔兽）");
        self.winAutoChatSubLabel.textColor = [NSColor systemGreenColor];
    } else if (enabled && !trusted) {
        self.autoChatItem.title = ordr_tr(@"⚒ 채팅 자동 입력 (ON · 권한 필요 → 복사 폴백)", @"⚒ Auto Chat Input (ON · Needs Permission)", @"⚒ チャット自動入力 (ON · 権限が必要)", @"⚒ 聊天自动输入 (开 · 需要权限)");
        self.winAutoChatSubLabel.stringValue = ordr_tr(@"ON · 손쉬운 사용 권한 필요 (허용 전 복사 폴백)", @"ON · Grant Accessibility permission (copies for now)", @"ON · 権限が必要 (許可前はコピー)", @"开 · 请授予辅助功能权限（当前自动复制）");
        self.winAutoChatSubLabel.textColor = [NSColor systemOrangeColor];
    } else {
        self.autoChatItem.title = ordr_tr(@"⚒ 채팅 자동 입력 (OFF · 클립보드 복사 모드)", @"⚒ Auto Chat Input (OFF · Copy Mode)", @"⚒ チャット自動入力 (OFF · コピーモード)", @"⚒ 聊天自动输入 (关 · 复制模式)");
        self.winAutoChatSubLabel.stringValue = ordr_tr(@"OFF · ⚒ 클릭 시 클립보드 복사 (Enter → Ctrl+V → Enter)", @"OFF · ⚒ copies command (Enter → Ctrl+V → Enter)", @"OFF · ⚒ クリックでコピー (Enter → Ctrl+V → Enter)", @"关 · 点击 ⚒ 复制指令 (Enter → Ctrl+V → Enter)");
        self.winAutoChatSubLabel.textColor = [NSColor secondaryLabelColor];
    }
    if (notify && g_on_autochat_changed) {
        g_on_autochat_changed(enabled ? 1 : 0);
    }
}

- (void)applyGuardState:(BOOL)enabled notifyRust:(BOOL)notify {
    NSControlStateValue st = enabled ? NSControlStateValueOn : NSControlStateValueOff;
    self.guardItem.state = st;
    self.winGuardCheck.state = st;
    self.guardItem.title = enabled
        ? ordr_tr(@"🛡 페이탈 · 연결 끊김 방지 (ON)", @"🛡 Anti-Fatal & Disconnect Guard (ON)", @"🛡 フェイタル・切断防止 (ON)", @"🛡 防崩溃与防断线保护 (开)")
        : ordr_tr(@"🛡 페이탈 · 연결 끊김 방지 (OFF)", @"🛡 Anti-Fatal & Disconnect Guard (OFF)", @"🛡 フェイタル・切断防止 (OFF)", @"🛡 防崩溃与防断线保护 (关)");
    if (notify && g_on_guard_changed) {
        g_on_guard_changed(enabled ? 1 : 0);
    }
}

- (void)selectLanguageFromMenu:(id)sender {
    NSMenuItem *item = (NSMenuItem *)sender;
    NSString *pref = item.representedObject;
    if (![pref isKindOfClass:[NSString class]]) return;
    [[NSUserDefaults standardUserDefaults] setObject:pref forKey:kLanguagePrefKey];
    [self refreshLocalizedUI];
}

- (void)refreshLocalizedUI {
    // First, so that everything rebuilt below already gets its text from Rust in the new language.
    if (g_on_lang_changed) {
        g_on_lang_changed((int32_t)ordr_current_lang());
    }
    self.savesNoteActive = NO;
    BOOL autoChat = [[NSUserDefaults standardUserDefaults] boolForKey:kAutoChatPrefKey];
    NSUserDefaults *ud = [NSUserDefaults standardUserDefaults];
    BOOL guardOn = ([ud objectForKey:kGuardPrefKey] == nil) ? YES : [ud boolForKey:kGuardPrefKey];
    BOOL loginOn = is_login_item_installed();

    [self buildStatusBarMenu];
    [self buildMiniWindow];
    [self applyAutoChatState:autoChat notifyRust:NO];
    [self applyGuardState:guardOn notifyRust:NO];
    [self applyLoginItemState:loginOn];
    [self rebuildQuickCommandButtons];
    [self syncOverlayControls];

    if (self.clearsWindow) {
        BOOL wasVis = self.clearsWindow.visible;
        [self.clearsWindow orderOut:nil];
        self.clearsWindow = nil;
        if (wasVis) {
            [self showClearsWindow:nil];
        }
    }
    if (self.savesWindow) {
        BOOL wasVis = self.savesWindow.visible;
        NSRect frame = self.savesWindow.frame;
        NSString *selected = [self selectedSaveID];
        [self.savesWindow orderOut:nil];
        self.savesWindow = nil;
        if (wasVis) {
            [self buildSavesWindowIfNeeded];
            [self.savesWindow setFrame:frame display:NO];
            [self selectSaveWithID:selected];
            [self showSavesWindow:nil];
        }
    }
}

- (void)setGuardEnabledUI:(BOOL)next {
    [[NSUserDefaults standardUserDefaults] setBool:next forKey:kGuardPrefKey];
    [self applyGuardState:next notifyRust:YES];
}

- (void)toggleGuard:(id)sender {
    BOOL next = (self.guardItem.state != NSControlStateValueOn);
    [self setGuardEnabledUI:next];
}

- (void)toggleGuardFromWindow:(id)sender {
    BOOL next = (self.winGuardCheck.state == NSControlStateValueOn);
    [self setGuardEnabledUI:next];
}

- (void)applyLoginItemState:(BOOL)enabled {
    NSControlStateValue st = enabled ? NSControlStateValueOn : NSControlStateValueOff;
    self.loginItem.state = st;
    self.winLoginCheck.state = st;
    if (enabled && login_item_requires_approval()) {
        self.loginItem.title = ordr_tr(@"Mac 로그인 시 자동 실행 (시스템 설정 승인 필요)",
                                       @"Launch at Login (Approval Required)",
                                       @"ログイン時に自動起動 (承認が必要)",
                                       @"开机自动启动（需系统设置批准）");
    } else {
        self.loginItem.title = enabled
            ? ordr_tr(@"Mac 로그인 시 자동 실행 (ON)", @"Launch at Login (ON)", @"ログイン時に自動起動 (ON)", @"开机自动启动 (开)")
            : ordr_tr(@"Mac 로그인 시 자동 실행 (OFF)", @"Launch at Login (OFF)", @"ログイン時に自動起動 (OFF)", @"开机自动启动 (关)");
    }
}

- (void)setAutoChatEnabled:(BOOL)next {
    [[NSUserDefaults standardUserDefaults] setBool:next forKey:kAutoChatPrefKey];
    if (next && !AXIsProcessTrusted()) {
        NSDictionary *opts = @{(__bridge id)kAXTrustedCheckOptionPrompt : @YES};
        AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)opts);
    }
    [self applyAutoChatState:next notifyRust:YES];
}

- (void)toggleAutoChat:(id)sender {
    BOOL next = (self.autoChatItem.state != NSControlStateValueOn);
    [self setAutoChatEnabled:next];
}

- (void)toggleAutoChatFromWindow:(id)sender {
    BOOL next = (self.winAutoChatCheck.state == NSControlStateValueOn);
    [self setAutoChatEnabled:next];
}

- (void)setLoginItemEnabledUI:(BOOL)next {
    set_login_item_enabled(next, YES);
    [self applyLoginItemState:is_login_item_installed()];
}

- (void)toggleLoginItem:(id)sender {
    BOOL next = (self.loginItem.state != NSControlStateValueOn);
    [self setLoginItemEnabledUI:next];
}

- (void)toggleLoginItemFromWindow:(id)sender {
    BOOL next = (self.winLoginCheck.state == NSControlStateValueOn);
    [self setLoginItemEnabledUI:next];
}

- (void)setPostchatText:(NSString *)text {
    self.postchatLine.title = text;
    self.winPostchatLabel.stringValue = text;
}

- (void)openAccessibilitySettings:(id)sender {
    NSURL *url = [NSURL URLWithString:@"x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"];
    [[NSWorkspace sharedWorkspace] openURL:url];
}

- (void)openLocalHelper:(id)sender {
    NSURL *url = [NSURL URLWithString:kLocalHelperURL];
    [[NSWorkspace sharedWorkspace] openURL:url];
}

- (void)openTmoHelper:(id)sender {
    NSURL *url = [NSURL URLWithString:kTmoHelperURL];
    [[NSWorkspace sharedWorkspace] openURL:url];
}

- (void)openMapCacheFolder:(id)sender {
    NSString *path = [NSHomeDirectory() stringByAppendingPathComponent:
                      @"Library/Application Support/ordr_helper_mac/map_cache"];
    [[NSFileManager defaultManager] createDirectoryAtPath:path
                              withIntermediateDirectories:YES
                                               attributes:nil
                                                    error:nil];
    [[NSWorkspace sharedWorkspace] openURL:[NSURL fileURLWithPath:path]];
}

- (void)triggerOpenRules:(id)sender {
    if (g_on_open_rules) {
        g_on_open_rules();
    }
    NSString *file = [NSHomeDirectory() stringByAppendingPathComponent:@"Library/Application Support/ordr_helper_mac/addon_rules.json"];
    if ([[NSFileManager defaultManager] fileExistsAtPath:file]) {
        [[NSWorkspace sharedWorkspace] activateFileViewerSelectingURLs:@[ [NSURL fileURLWithPath:file] ]];
    }
}

- (void)triggerManualClear:(id)sender {
    if (g_on_manual_clear) {
        g_on_manual_clear();
    }
}

- (void)openMapsFolder:(id)sender {
    NSString *path = [NSHomeDirectory() stringByAppendingPathComponent:
                      @"Library/Application Support/Blizzard/Warcraft III/Maps/Download"];
    [[NSWorkspace sharedWorkspace] openURL:[NSURL fileURLWithPath:path]];
}

- (void)triggerRescan:(id)sender {
    if (g_on_rescan) {
        g_on_rescan();
    }
}

- (void)quitApp:(id)sender {
    menubar_set_session_guard(0);
    [self unregisterGlobalHotKeys];
    [self destroyOverlay];
    if (g_on_quit) {
        g_on_quit();
    }
    [NSApp terminate:nil];
}

@end

// MARK: - C FFI Entrypoints

void menubar_run(VoidCallback on_rescan,
                 VoidCallback on_quit,
                 BoolCallback on_autochat_changed,
                 BoolCallback on_guard_changed,
                 BoolCallback on_lang_changed,
                 VoidCallback on_manual_clear,
                 StrCallback on_quick_chat,
                 VoidCallback on_open_rules,
                 int32_t open_window_on_launch) {
    @autoreleasepool {
        g_on_rescan = on_rescan;
        g_on_quit = on_quit;
        g_on_autochat_changed = on_autochat_changed;
        g_on_guard_changed = on_guard_changed;
        g_on_lang_changed = on_lang_changed;
        g_on_manual_clear = on_manual_clear;
        g_on_quick_chat = on_quick_chat;
        g_on_open_rules = on_open_rules;
        g_open_window_on_launch = (open_window_on_launch != 0);

        NSApplication *app = [NSApplication sharedApplication];
        [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
        g_controller = [[OrdrMenuController alloc] init];
        app.delegate = g_controller;
        [app run];
    }
}

void menubar_notify_clears_changed(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (g_controller && g_controller.clearsWindow && g_controller.clearsWindow.visible) {
            [g_controller reloadClearsWindowData];
        }
    });
}

void menubar_update(int32_t conn_state,
                    const char *short_title,
                    const char *state_line,
                    const char *extra_line,
                    const char *clears_line,
                    const char *server_line,
                    const char *offset_line) {
    NSString *sTitle = short_title ? [NSString stringWithUTF8String:short_title] : @"○ ORDR";
    NSString *sState = state_line ? [NSString stringWithUTF8String:state_line] : @"";
    NSString *sExtra = extra_line ? [NSString stringWithUTF8String:extra_line] : @"";
    NSString *sClears = clears_line ? [NSString stringWithUTF8String:clears_line] : @"";
    NSString *sServer = server_line ? [NSString stringWithUTF8String:server_line] : @"";
    NSString *sOffset = offset_line ? [NSString stringWithUTF8String:offset_line] : @"";

    dispatch_async(dispatch_get_main_queue(), ^{
        if (!g_controller) return;
        if (g_controller.statusItem.button) {
            g_controller.statusItem.button.title = sTitle;
        }
        g_controller.stateLine.title = sState;
        g_controller.extraLine.title = sExtra;
        g_controller.clearsLine.title = sClears;
        g_controller.serverLine.title = sServer;
        g_controller.offsetLine.title = sOffset;

        g_controller.winStateLabel.stringValue = sState;
        g_controller.winExtraLabel.stringValue = sExtra;
        g_controller.winClearsLabel.stringValue = sClears;
        g_controller.winServerLabel.stringValue = sServer;
        g_controller.winOffsetLabel.stringValue = sOffset;

        if (conn_state == 2) {
            g_controller.winDotLabel.textColor = [NSColor systemGreenColor];
            g_controller.winBadgeLabel.stringValue = ordr_tr(@"실시간 연동 중", @"Live", @"ライブ連携中", @"实时联动中");
            g_controller.winBadgeLabel.textColor = [NSColor systemGreenColor];
        } else if (conn_state == 1) {
            g_controller.winDotLabel.textColor = [NSColor systemOrangeColor];
            g_controller.winBadgeLabel.stringValue = ordr_tr(@"WC3 로비", @"WC3 Lobby", @"WC3 ロビー", @"WC3 大厅");
            g_controller.winBadgeLabel.textColor = [NSColor systemOrangeColor];
        } else {
            g_controller.winDotLabel.textColor = [NSColor systemGrayColor];
            g_controller.winBadgeLabel.stringValue = ordr_tr(@"대기 중", @"Waiting", @"待機中", @"等待中");
            g_controller.winBadgeLabel.textColor = [NSColor secondaryLabelColor];
        }

        BOOL enabled = (g_controller.autoChatItem.state == NSControlStateValueOn);
        [g_controller applyAutoChatState:enabled notifyRust:NO];
    });
}
