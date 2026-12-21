#import "menubar_internal.h"

VoidCallback g_on_rescan = NULL;
VoidCallback g_on_quit = NULL;
BoolCallback g_on_autochat_changed = NULL;
BoolCallback g_on_guard_changed = NULL;
VoidCallback g_on_manual_clear = NULL;
StrCallback g_on_quick_chat = NULL;
VoidCallback g_on_open_rules = NULL;
static BOOL g_open_window_on_launch = YES;

static const UInt32 kHotKeyOverlayId = 1;
static const UInt32 kHotKeyClickThroughId = 2;

NSString *const kLocalHelperURL = @"http://127.0.0.1:25625/helper";
NSString *const kTmoHelperURL = @"https://tmo.gg/g/ord/build-helper";
NSString *const kAutoChatPrefKey = @"ORDRHelperAutoChatEnabled";
NSString *const kGuardPrefKey = @"ORDRHelperGuardEnabled";
NSString *const kOverlayAlphaPrefKey = @"ORDRHelperOverlayAlpha";
NSString *const kOverlayFramePrefKey = @"ORDRHelperOverlayFrame";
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
    if (notification.object == self.overlayPanel && self.overlayPanel) {
        [[NSUserDefaults standardUserDefaults] setObject:NSStringFromRect(self.overlayPanel.frame)
                                                  forKey:kOverlayFramePrefKey];
    }
}

- (void)windowDidResize:(NSNotification *)notification {
    if (notification.object == self.overlayPanel && self.overlayPanel) {
        [[NSUserDefaults standardUserDefaults] setObject:NSStringFromRect(self.overlayPanel.frame)
                                                  forKey:kOverlayFramePrefKey];
    }
}

- (void)buildStatusBarMenu {
    self.statusItem = [[NSStatusBar systemStatusBar] statusItemWithLength:NSVariableStatusItemLength];
    if (self.statusItem.button) {
        self.statusItem.button.title = @"○ ORDR";
    }

    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"ordr_helper_mac"];

    NSMenuItem *openWindowItem = [[NSMenuItem alloc] initWithTitle:@"상태 창 열기"
                                                            action:@selector(showWindow:)
                                                     keyEquivalent:@"w"];
    openWindowItem.target = self;
    [menu addItem:openWindowItem];

    self.overlayToggleMenuItem = [[NSMenuItem alloc] initWithTitle:@"오버레이 열기 (⌥⌘O)"
                                                            action:@selector(toggleOverlay:)
                                                     keyEquivalent:@""];
    self.overlayToggleMenuItem.target = self;
    [menu addItem:self.overlayToggleMenuItem];

    self.overlayClickThroughMenuItem = [[NSMenuItem alloc] initWithTitle:@"오버레이 클릭 투과 (OFF · ⌥⌘T)"
                                                                  action:@selector(toggleOverlayClickThrough:)
                                                           keyEquivalent:@""];
    self.overlayClickThroughMenuItem.target = self;
    [menu addItem:self.overlayClickThroughMenuItem];

    [menu addItem:[NSMenuItem separatorItem]];

    self.stateLine = [[NSMenuItem alloc] initWithTitle:@"Warcraft III 대기 중 (실행 시 자동 연동)" action:nil keyEquivalent:@""];
    self.stateLine.enabled = NO;
    [menu addItem:self.stateLine];

    self.extraLine = [[NSMenuItem alloc] initWithTitle:@"특수 감지(오로성·어빌리티·밴): 없음" action:nil keyEquivalent:@""];
    self.extraLine.enabled = NO;
    [menu addItem:self.extraLine];

    self.clearsLine = [[NSMenuItem alloc] initWithTitle:@"클리어 기록: 0회 (승리·세이브 자동 저장)" action:nil keyEquivalent:@""];
    self.clearsLine.enabled = NO;
    [menu addItem:self.clearsLine];

    self.postchatLine = [[NSMenuItem alloc] initWithTitle:@"최근 ⚒ 명령어: 없음 (기본: 클립보드 복사)" action:nil keyEquivalent:@""];
    self.postchatLine.enabled = NO;
    [menu addItem:self.postchatLine];

    self.serverLine = [[NSMenuItem alloc] initWithTitle:@"웹 브릿지: http://127.0.0.1:25625" action:nil keyEquivalent:@""];
    self.serverLine.enabled = NO;
    [menu addItem:self.serverLine];

    self.offsetLine = [[NSMenuItem alloc] initWithTitle:@"동적 오프셋: WC3 실행 시 자동 스캔" action:nil keyEquivalent:@""];
    self.offsetLine.enabled = NO;
    [menu addItem:self.offsetLine];

    [menu addItem:[NSMenuItem separatorItem]];

    NSMenuItem *openWeb = [[NSMenuItem alloc] initWithTitle:@"로컬 조합도우미 열기 (브라우저)"
                                                     action:@selector(openLocalHelper:)
                                              keyEquivalent:@"o"];
    openWeb.target = self;
    [menu addItem:openWeb];

    NSMenuItem *openTmoWeb = [[NSMenuItem alloc] initWithTitle:@"TMO.GG 웹 열기 (외부 호환)"
                                                        action:@selector(openTmoHelper:)
                                                 keyEquivalent:@""];
    openTmoWeb.target = self;
    [menu addItem:openTmoWeb];

    NSMenuItem *openClears = [[NSMenuItem alloc] initWithTitle:@"클리어 기록 & 통계 보기"
                                                        action:@selector(showClearsWindow:)
                                                 keyEquivalent:@"l"];
    openClears.target = self;
    [menu addItem:openClears];

    NSMenuItem *manualClear = [[NSMenuItem alloc] initWithTitle:@"현재 판 클리어 수동 저장"
                                                         action:@selector(triggerManualClear:)
                                                  keyEquivalent:@"s"];
    manualClear.target = self;
    [menu addItem:manualClear];

    NSMenuItem *openRules = [[NSMenuItem alloc] initWithTitle:@"애드온 규칙 편집 (addon_rules.json)"
                                                       action:@selector(triggerOpenRules:)
                                                keyEquivalent:@""];
    openRules.target = self;
    [menu addItem:openRules];

    NSMenuItem *openMapDir = [[NSMenuItem alloc] initWithTitle:@"워크래프트3 맵 폴더 열기"
                                                        action:@selector(openMapsFolder:)
                                                 keyEquivalent:@""];
    openMapDir.target = self;
    [menu addItem:openMapDir];

    NSMenuItem *openCacheDir = [[NSMenuItem alloc] initWithTitle:@"추출된 맵 데이터 폴더 열기 (units/recipes/icons)"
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

    NSMenuItem *openAxItem = [[NSMenuItem alloc] initWithTitle:@"손쉬운 사용 권한 설정 열기…"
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

    NSMenuItem *rescanItem = [[NSMenuItem alloc] initWithTitle:@"동적 오프셋 · 규칙 재스캔"
                                                        action:@selector(triggerRescan:)
                                                 keyEquivalent:@"r"];
    rescanItem.target = self;
    [menu addItem:rescanItem];

    [menu addItem:[NSMenuItem separatorItem]];

    NSMenuItem *quitItem = [[NSMenuItem alloc] initWithTitle:@"ordr_helper_mac 완전 종료"
                                                      action:@selector(quitApp:)
                                               keyEquivalent:@"q"];
    quitItem.target = self;
    [menu addItem:quitItem];

    self.statusItem.menu = menu;
}

- (void)buildMiniWindow {
    NSRect frame = NSMakeRect(0, 0, 412, 574);
    NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable;
    NSWindow *win = [[NSWindow alloc] initWithContentRect:frame
                                                styleMask:style
                                                  backing:NSBackingStoreBuffered
                                                    defer:NO];
    win.title = @"ordr_helper_mac";
    win.releasedWhenClosed = NO;
    win.delegate = self;
    [win center];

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
                                    @"대기 중",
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
                                    @"Warcraft III 대기 중 (실행 시 자동 연동)",
                                    [NSFont systemFontOfSize:12.5 weight:NSFontWeightSemibold],
                                    [NSColor labelColor]);
    self.winExtraLabel = make_label(NSMakeRect(12, 33, 356, 18),
                                    @"특수 감지(오로성·어빌리티·밴): 없음",
                                    [NSFont systemFontOfSize:11.5],
                                    [NSColor secondaryLabelColor]);
    self.winServerLabel = make_label(NSMakeRect(12, 54, 356, 18),
                                     @"웹 브릿지: http://127.0.0.1:25625",
                                     [NSFont systemFontOfSize:11.5],
                                     [NSColor secondaryLabelColor]);
    self.winOffsetLabel = make_label(NSMakeRect(12, 76, 356, 16),
                                     @"동적 오프셋: WC3 실행 시 자동 스캔",
                                     [NSFont monospacedSystemFontOfSize:10.5 weight:NSFontWeightRegular],
                                     [NSColor tertiaryLabelColor]);
    [c1 addSubview:self.winStateLabel];
    [c1 addSubview:self.winExtraLabel];
    [c1 addSubview:self.winServerLabel];
    [c1 addSubview:self.winOffsetLabel];
    [root addSubview:card1];

    // Action Row: On-Demand Overlay (⌥⌘O) + Browser Open
    self.winOverlayBtn = make_button(NSMakeRect(16, 156, 206, 34),
                                     @"오버레이 열기 (⌥⌘O)",
                                     self,
                                     @selector(toggleOverlay:));
    self.winOverlayBtn.controlSize = NSControlSizeLarge;
    self.winOverlayBtn.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightSemibold];
    self.winOverlayBtn.bezelColor = [NSColor controlAccentColor];
    [root addSubview:self.winOverlayBtn];

    NSButton *openWebBtn = make_button(NSMakeRect(230, 156, 166, 34),
                                       @"브라우저로 열기",
                                       self,
                                       @selector(openLocalHelper:));
    openWebBtn.controlSize = NSControlSizeLarge;
    openWebBtn.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    [root addSubview:openWebBtn];

    // Overlay Quick Controls (Opacity + Click-through ⌥⌘T)
    NSView *cardOv = make_card(NSMakeRect(16, 198, 380, 42));
    NSView *cOv = ((NSBox *)cardOv).contentView;

    NSTextField *alphaTitle = make_label(NSMakeRect(12, 12, 40, 18),
                                         @"투명도",
                                         [NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium],
                                         [NSColor secondaryLabelColor]);
    [cOv addSubview:alphaTitle];

    self.winOverlayAlphaSlider = [[NSSlider alloc] initWithFrame:NSMakeRect(54, 10, 128, 22)];
    self.winOverlayAlphaSlider.minValue = 0.40;
    self.winOverlayAlphaSlider.maxValue = 1.00;
    self.winOverlayAlphaSlider.doubleValue = self.overlayAlpha;
    self.winOverlayAlphaSlider.continuous = YES;
    self.winOverlayAlphaSlider.target = self;
    self.winOverlayAlphaSlider.action = @selector(overlayAlphaChanged:);
    [cOv addSubview:self.winOverlayAlphaSlider];

    self.winOverlayAlphaLabel = make_label(NSMakeRect(186, 12, 36, 18),
                                           [NSString stringWithFormat:@"%d%%", (int)llround(self.overlayAlpha * 100.0)],
                                           [NSFont monospacedDigitSystemFontOfSize:11.5 weight:NSFontWeightMedium],
                                           [NSColor secondaryLabelColor]);
    [cOv addSubview:self.winOverlayAlphaLabel];

    self.winOverlayClickThroughCheck = [[NSButton alloc] initWithFrame:NSMakeRect(228, 11, 144, 20)];
    [self.winOverlayClickThroughCheck setButtonType:NSButtonTypeSwitch];
    self.winOverlayClickThroughCheck.title = @"클릭 투과 (⌥⌘T)";
    self.winOverlayClickThroughCheck.font = [NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium];
    self.winOverlayClickThroughCheck.target = self;
    self.winOverlayClickThroughCheck.action = @selector(toggleOverlayClickThroughFromWindow:);
    [cOv addSubview:self.winOverlayClickThroughCheck];
    [root addSubview:cardOv];

    // Quick Chat Commands Card
    NSView *cardQuick = make_card(NSMakeRect(16, 248, 380, 58));
    NSView *cQ = ((NSBox *)cardQuick).contentView;

    NSTextField *qTitle = make_label(NSMakeRect(12, 7, 240, 16),
                                     @"자주 쓰는 원랜디 퀵 명령어 (1클릭 복사/자동입력)",
                                     [NSFont systemFontOfSize:11.0 weight:NSFontWeightMedium],
                                     [NSColor secondaryLabelColor]);
    [cQ addSubview:qTitle];

    NSButton *editQuickBtn = make_button(NSMakeRect(316, 5, 52, 20),
                                         @"편집",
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
    self.winAutoChatCheck.title = @"⚒ 채팅 자동 입력";
    self.winAutoChatCheck.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    self.winAutoChatCheck.target = self;
    self.winAutoChatCheck.action = @selector(toggleAutoChatFromWindow:);
    [c2 addSubview:self.winAutoChatCheck];

    NSButton *axBtn = make_button(NSMakeRect(284, 8, 84, 24),
                                  @"권한 설정",
                                  self,
                                  @selector(openAccessibilitySettings:));
    axBtn.controlSize = NSControlSizeSmall;
    axBtn.font = [NSFont systemFontOfSize:11.0 weight:NSFontWeightMedium];
    [c2 addSubview:axBtn];

    self.winAutoChatSubLabel = make_label(NSMakeRect(30, 32, 338, 16),
                                          @"OFF · ⚒ 클릭 시 클립보드 복사 (Enter → Ctrl+V → Enter)",
                                          [NSFont systemFontOfSize:11.0],
                                          [NSColor secondaryLabelColor]);
    [c2 addSubview:self.winAutoChatSubLabel];

    self.winPostchatLabel = make_label(NSMakeRect(12, 50, 356, 16),
                                       @"최근 ⚒ 명령어: 없음",
                                       [NSFont systemFontOfSize:11.0],
                                       [NSColor tertiaryLabelColor]);
    [c2 addSubview:self.winPostchatLabel];

    self.winGuardCheck = [[NSButton alloc] initWithFrame:NSMakeRect(12, 72, 356, 20)];
    [self.winGuardCheck setButtonType:NSButtonTypeSwitch];
    self.winGuardCheck.title = @"🛡 페이탈 · 연결 끊김 방지 (게임 중 절전 차단 · 메모리 감시)";
    self.winGuardCheck.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
    self.winGuardCheck.target = self;
    self.winGuardCheck.action = @selector(toggleGuardFromWindow:);
    [c2 addSubview:self.winGuardCheck];

    self.winLoginCheck = [[NSButton alloc] initWithFrame:NSMakeRect(12, 98, 356, 20)];
    [self.winLoginCheck setButtonType:NSButtonTypeSwitch];
    self.winLoginCheck.title = @"Mac 로그인 시 자동 실행 (메뉴바 백그라운드)";
    self.winLoginCheck.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    self.winLoginCheck.target = self;
    self.winLoginCheck.action = @selector(toggleLoginItemFromWindow:);
    [c2 addSubview:self.winLoginCheck];
    [root addSubview:card2];

    // Card 3: Clears log & Stats Viewer
    NSView *card3 = make_card(NSMakeRect(16, 450, 380, 66));
    NSView *c3 = ((NSBox *)card3).contentView;

    self.winClearsLabel = make_label(NSMakeRect(12, 10, 356, 18),
                                     @"클리어 기록: 0회 (승리·세이브 자동 저장)",
                                     [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium],
                                     [NSColor labelColor]);
    [c3 addSubview:self.winClearsLabel];

    NSButton *openClearsBtn = make_button(NSMakeRect(12, 34, 174, 24),
                                          @"기록 · 통계 보기",
                                          self,
                                          @selector(showClearsWindow:));
    openClearsBtn.controlSize = NSControlSizeSmall;
    [c3 addSubview:openClearsBtn];

    NSButton *saveClearBtn = make_button(NSMakeRect(194, 34, 174, 24),
                                         @"현재 판 수동 저장",
                                         self,
                                         @selector(triggerManualClear:));
    saveClearBtn.controlSize = NSControlSizeSmall;
    [c3 addSubview:saveClearBtn];
    [root addSubview:card3];

    // Footer buttons
    NSButton *rulesBtn = make_button(NSMakeRect(16, 528, 92, 24),
                                     @"규칙 JSON",
                                     self,
                                     @selector(triggerOpenRules:));
    rulesBtn.controlSize = NSControlSizeSmall;
    [root addSubview:rulesBtn];

    NSButton *mapDirBtn = make_button(NSMakeRect(114, 528, 88, 24),
                                      @"맵 폴더",
                                      self,
                                      @selector(openMapsFolder:));
    mapDirBtn.controlSize = NSControlSizeSmall;
    [root addSubview:mapDirBtn];

    NSButton *rescanBtn = make_button(NSMakeRect(208, 528, 92, 24),
                                      @"오프셋 재스캔",
                                      self,
                                      @selector(triggerRescan:));
    rescanBtn.controlSize = NSControlSizeSmall;
    [root addSubview:rescanBtn];

    NSButton *quitBtn = make_button(NSMakeRect(314, 528, 82, 24),
                                    @"완전 종료",
                                    self,
                                    @selector(quitApp:));
    quitBtn.controlSize = NSControlSizeSmall;
    [root addSubview:quitBtn];

    self.panelWindow = win;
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
        self.autoChatItem.title = @"⚒ 채팅 자동 입력 (ON · 권한 허용됨)";
        self.winAutoChatSubLabel.stringValue = @"ON · 손쉬운 사용 권한 허용됨 (워3 자동 입력)";
        self.winAutoChatSubLabel.textColor = [NSColor systemGreenColor];
    } else if (enabled && !trusted) {
        self.autoChatItem.title = @"⚒ 채팅 자동 입력 (ON · 권한 필요 → 복사 폴백)";
        self.winAutoChatSubLabel.stringValue = @"ON · 손쉬운 사용 권한 필요 (허용 전 복사 폴백)";
        self.winAutoChatSubLabel.textColor = [NSColor systemOrangeColor];
    } else {
        self.autoChatItem.title = @"⚒ 채팅 자동 입력 (OFF · 클립보드 복사 모드)";
        self.winAutoChatSubLabel.stringValue = @"OFF · ⚒ 클릭 시 클립보드 복사 (Enter → Ctrl+V → Enter)";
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
        ? @"🛡 페이탈 · 연결 끊김 방지 (ON)"
        : @"🛡 페이탈 · 연결 끊김 방지 (OFF)";
    if (notify && g_on_guard_changed) {
        g_on_guard_changed(enabled ? 1 : 0);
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
        self.loginItem.title = @"Mac 로그인 시 자동 실행 (시스템 설정에서 승인 필요)";
    } else {
        self.loginItem.title = enabled
            ? @"Mac 로그인 시 자동 실행 (ON)"
            : @"Mac 로그인 시 자동 실행 (OFF)";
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
                 VoidCallback on_manual_clear,
                 StrCallback on_quick_chat,
                 VoidCallback on_open_rules,
                 int32_t open_window_on_launch) {
    @autoreleasepool {
        g_on_rescan = on_rescan;
        g_on_quit = on_quit;
        g_on_autochat_changed = on_autochat_changed;
        g_on_guard_changed = on_guard_changed;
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
            g_controller.winBadgeLabel.stringValue = @"실시간 연동 중";
            g_controller.winBadgeLabel.textColor = [NSColor systemGreenColor];
        } else if (conn_state == 1) {
            g_controller.winDotLabel.textColor = [NSColor systemOrangeColor];
            g_controller.winBadgeLabel.stringValue = @"WC3 로비";
            g_controller.winBadgeLabel.textColor = [NSColor systemOrangeColor];
        } else {
            g_controller.winDotLabel.textColor = [NSColor systemGrayColor];
            g_controller.winBadgeLabel.stringValue = @"대기 중";
            g_controller.winBadgeLabel.textColor = [NSColor secondaryLabelColor];
        }

        BOOL enabled = (g_controller.autoChatItem.state == NSControlStateValueOn);
        [g_controller applyAutoChatState:enabled notifyRust:NO];
    });
}
