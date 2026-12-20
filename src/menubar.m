#import <ApplicationServices/ApplicationServices.h>
#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>

typedef void (*VoidCallback)(void);
typedef void (*BoolCallback)(int32_t);

static VoidCallback g_on_rescan = NULL;
static VoidCallback g_on_quit = NULL;
static BoolCallback g_on_autochat_changed = NULL;
static VoidCallback g_on_manual_clear = NULL;
static BOOL g_open_window_on_launch = YES;

static const CGKeyCode kKeyReturn = 0x24;
static const CGKeyCode kKeyAnsiV = 0x09;

static NSString *const kTmoHelperURL = @"https://tmo.gg/g/ord/build-helper";
static NSString *const kAutoChatPrefKey = @"ORDRHelperAutoChatEnabled";
static NSString *const kOverlayAlphaPrefKey = @"ORDRHelperOverlayAlpha";
static NSString *const kOverlayFramePrefKey = @"ORDRHelperOverlayFrame";
static NSString *const kLaunchAgentLabel = @"com.ordrhelper.mac";
static NSString *const kLaunchAgentRelPath = @"Library/LaunchAgents/com.ordrhelper.mac.plist";
static NSString *const kLegacyLaunchAgentRelPath = @"Library/LaunchAgents/gg.tmo.mac.plist";
static NSString *const kClearsRelDir = @"Library/Application Support/ordr_helper_mac";
static NSString *const kClearsRelPath = @"Library/Application Support/ordr_helper_mac/clears.json";

static void send_key_event(CGKeyCode keyCode, CGEventFlags flags) {
    CGEventRef down = CGEventCreateKeyboardEvent(NULL, keyCode, true);
    CGEventRef up = CGEventCreateKeyboardEvent(NULL, keyCode, false);
    if (down) {
        CGEventSetFlags(down, flags);
        CGEventPost(kCGHIDEventTap, down);
        CFRelease(down);
    }
    if (up) {
        CGEventSetFlags(up, flags);
        CGEventPost(kCGHIDEventTap, up);
        CFRelease(up);
    }
}

static NSString *launch_agent_path(void) {
    return [NSHomeDirectory() stringByAppendingPathComponent:kLaunchAgentRelPath];
}

static BOOL is_login_item_installed(void) {
    return [[NSFileManager defaultManager] fileExistsAtPath:launch_agent_path()];
}

static BOOL set_login_item_enabled(BOOL enabled) {
    NSFileManager *fm = [NSFileManager defaultManager];
    NSString *plistPath = launch_agent_path();
    NSString *legacyPath = [NSHomeDirectory() stringByAppendingPathComponent:kLegacyLaunchAgentRelPath];
    if ([fm fileExistsAtPath:legacyPath]) {
        [fm removeItemAtPath:legacyPath error:nil];
    }

    if (!enabled) {
        if ([fm fileExistsAtPath:plistPath]) {
            return [fm removeItemAtPath:plistPath error:nil];
        }
        return YES;
    }

    NSString *execPath = [[NSBundle mainBundle] executablePath];
    if (!execPath || execPath.length == 0) {
        execPath = [[[NSProcessInfo processInfo] arguments] firstObject];
    }
    if (!execPath || execPath.length == 0) {
        return NO;
    }

    NSString *agentsDir = [plistPath stringByDeletingLastPathComponent];
    [fm createDirectoryAtPath:agentsDir withIntermediateDirectories:YES attributes:nil error:nil];

    NSDictionary *plistDict = @{
        @"Label" : kLaunchAgentLabel,
        @"ProgramArguments" : @[ execPath, @"--background" ],
        @"RunAtLoad" : @YES,
        @"KeepAlive" : @NO,
        @"ProcessType" : @"Interactive",
    };
    NSError *err = nil;
    NSData *xmlData = [NSPropertyListSerialization dataWithPropertyList:plistDict
                                                                 format:NSPropertyListXMLFormat_v1_0
                                                                options:0
                                                                  error:&err];
    if (!xmlData || err) {
        return NO;
    }
    return [xmlData writeToFile:plistPath atomically:YES];
}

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

static NSRect load_saved_overlay_frame(void) {
    NSString *saved = [[NSUserDefaults standardUserDefaults] stringForKey:kOverlayFramePrefKey];
    if (saved && saved.length > 0) {
        NSRect r = NSRectFromString(saved);
        if (r.size.width >= 340 && r.size.height >= 320) {
            return r;
        }
    }
    NSScreen *screen = [NSScreen mainScreen];
    NSRect vis = screen ? screen.visibleFrame : NSMakeRect(0, 0, 1440, 900);
    CGFloat w = 460.0;
    CGFloat h = MIN(680.0, vis.size.height - 40.0);
    CGFloat x = NSMaxX(vis) - w - 18.0;
    CGFloat y = NSMaxY(vis) - h - 18.0;
    return NSMakeRect(x, y, w, h);
}

// MARK: - Native Flipped Card Helpers

@interface OrdrFlippedView : NSView
@end

@implementation OrdrFlippedView
- (BOOL)isFlipped {
    return YES;
}
@end

static NSTextField *make_label(NSRect frame, NSString *text, NSFont *font, NSColor *color) {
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

static NSView *make_card(NSRect frame) {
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

static NSButton *make_button(NSRect frame, NSString *title, id target, SEL action) {
    NSButton *btn = [[NSButton alloc] initWithFrame:frame];
    btn.title = title;
    btn.bezelStyle = NSBezelStyleRounded;
    btn.controlSize = NSControlSizeRegular;
    btn.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
    btn.target = target;
    btn.action = action;
    return btn;
}

// MARK: - Menu Bar + Native Mini Window + On-Demand WKWebView Overlay Controller

@interface OrdrMenuController : NSObject <NSApplicationDelegate, NSWindowDelegate>
// Menu bar items
@property (strong) NSStatusItem *statusItem;
@property (strong) NSMenuItem *overlayToggleMenuItem;
@property (strong) NSMenuItem *overlayClickThroughMenuItem;
@property (strong) NSMenuItem *stateLine;
@property (strong) NSMenuItem *extraLine;
@property (strong) NSMenuItem *clearsLine;
@property (strong) NSMenuItem *postchatLine;
@property (strong) NSMenuItem *serverLine;
@property (strong) NSMenuItem *offsetLine;
@property (strong) NSMenuItem *autoChatItem;
@property (strong) NSMenuItem *loginItem;

// Mini GUI window & controls
@property (strong) NSWindow *panelWindow;
@property (strong) NSTextField *winDotLabel;
@property (strong) NSTextField *winBadgeLabel;
@property (strong) NSTextField *winStateLabel;
@property (strong) NSTextField *winExtraLabel;
@property (strong) NSTextField *winServerLabel;
@property (strong) NSTextField *winOffsetLabel;
@property (strong) NSButton *winOverlayBtn;
@property (strong) NSSlider *winOverlayAlphaSlider;
@property (strong) NSTextField *winOverlayAlphaLabel;
@property (strong) NSButton *winOverlayClickThroughCheck;
@property (strong) NSButton *winAutoChatCheck;
@property (strong) NSTextField *winAutoChatSubLabel;
@property (strong) NSTextField *winPostchatLabel;
@property (strong) NSButton *winLoginCheck;
@property (strong) NSTextField *winClearsLabel;

// On-demand floating WKWebView overlay (nil when closed -> 0 MB extra RAM)
@property (strong) NSPanel *overlayPanel;
@property (strong) WKWebView *overlayWebView;
@property (strong) NSSlider *overlayBarSlider;
@property (strong) NSTextField *overlayBarAlphaLabel;
@property (assign) double overlayAlpha;
@property (assign) BOOL overlayClickThrough;
@end

static OrdrMenuController *g_controller = nil;

@implementation OrdrMenuController

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    self.overlayAlpha = load_saved_overlay_alpha();
    self.overlayClickThrough = NO;

    [self buildStatusBarMenu];
    [self buildMiniWindow];

    BOOL savedAuto = [[NSUserDefaults standardUserDefaults] boolForKey:kAutoChatPrefKey];
    [self applyAutoChatState:savedAuto notifyRust:YES];

    BOOL loginOn = is_login_item_installed();
    if (loginOn) {
        set_login_item_enabled(YES);
    }
    [self applyLoginItemState:loginOn];
    [self syncOverlayControls];

    if (g_open_window_on_launch) {
        [self showWindow:nil];
    }
}

- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag {
    [self showWindow:nil];
    return YES;
}

- (BOOL)windowShouldClose:(NSWindow *)sender {
    if (sender == self.overlayPanel) {
        // Destroy WKWebView completely on close to reclaim all WebKit memory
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

    self.overlayToggleMenuItem = [[NSMenuItem alloc] initWithTitle:@"오버레이 열기 (게임 위 조합표)"
                                                            action:@selector(toggleOverlay:)
                                                     keyEquivalent:@"v"];
    self.overlayToggleMenuItem.target = self;
    [menu addItem:self.overlayToggleMenuItem];

    self.overlayClickThroughMenuItem = [[NSMenuItem alloc] initWithTitle:@"오버레이 클릭 투과 (OFF)"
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

    NSMenuItem *openWeb = [[NSMenuItem alloc] initWithTitle:@"TMO.GG 조합도우미 열기 (브라우저)"
                                                     action:@selector(openTmoHelper:)
                                              keyEquivalent:@"o"];
    openWeb.target = self;
    [menu addItem:openWeb];

    NSMenuItem *openClears = [[NSMenuItem alloc] initWithTitle:@"클리어 기록 열기 (clears.json)"
                                                        action:@selector(openClearsLog:)
                                                 keyEquivalent:@"l"];
    openClears.target = self;
    [menu addItem:openClears];

    NSMenuItem *manualClear = [[NSMenuItem alloc] initWithTitle:@"현재 판 클리어 수동 저장"
                                                         action:@selector(triggerManualClear:)
                                                  keyEquivalent:@"s"];
    manualClear.target = self;
    [menu addItem:manualClear];

    NSMenuItem *openMapDir = [[NSMenuItem alloc] initWithTitle:@"워크래프트3 맵 폴더 열기"
                                                        action:@selector(openMapsFolder:)
                                                 keyEquivalent:@""];
    openMapDir.target = self;
    [menu addItem:openMapDir];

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

    self.loginItem = [[NSMenuItem alloc] initWithTitle:@""
                                                action:@selector(toggleLoginItem:)
                                         keyEquivalent:@""];
    self.loginItem.target = self;
    [menu addItem:self.loginItem];

    NSMenuItem *rescanItem = [[NSMenuItem alloc] initWithTitle:@"동적 오프셋 재스캔"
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
    NSRect frame = NSMakeRect(0, 0, 400, 482);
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

    self.winBadgeLabel = make_label(NSMakeRect(210, 17, 126, 18),
                                    @"대기 중",
                                    [NSFont systemFontOfSize:11.5 weight:NSFontWeightSemibold],
                                    [NSColor secondaryLabelColor]);
    self.winBadgeLabel.alignment = NSTextAlignmentRight;
    [root addSubview:self.winBadgeLabel];

    NSTextField *verLbl = make_label(NSMakeRect(340, 17, 44, 18),
                                     @"v0.2.1",
                                     [NSFont systemFontOfSize:11.0],
                                     [NSColor tertiaryLabelColor]);
    verLbl.alignment = NSTextAlignmentRight;
    [root addSubview:verLbl];

    // Card 1: Live WC3 status
    NSView *card1 = make_card(NSMakeRect(16, 46, 368, 104));
    NSView *c1 = ((NSBox *)card1).contentView;
    self.winStateLabel = make_label(NSMakeRect(12, 10, 344, 20),
                                    @"Warcraft III 대기 중 (실행 시 자동 연동)",
                                    [NSFont systemFontOfSize:12.5 weight:NSFontWeightSemibold],
                                    [NSColor labelColor]);
    self.winExtraLabel = make_label(NSMakeRect(12, 34, 344, 18),
                                    @"특수 감지(오로성·어빌리티·밴): 없음",
                                    [NSFont systemFontOfSize:11.5],
                                    [NSColor secondaryLabelColor]);
    self.winServerLabel = make_label(NSMakeRect(12, 56, 344, 18),
                                     @"웹 브릿지: http://127.0.0.1:25625",
                                     [NSFont systemFontOfSize:11.5],
                                     [NSColor secondaryLabelColor]);
    self.winOffsetLabel = make_label(NSMakeRect(12, 78, 344, 16),
                                     @"동적 오프셋: WC3 실행 시 자동 스캔",
                                     [NSFont monospacedSystemFontOfSize:10.5 weight:NSFontWeightRegular],
                                     [NSColor tertiaryLabelColor]);
    [c1 addSubview:self.winStateLabel];
    [c1 addSubview:self.winExtraLabel];
    [c1 addSubview:self.winServerLabel];
    [c1 addSubview:self.winOffsetLabel];
    [root addSubview:card1];

    // Action Row: On-Demand Overlay + Browser Open
    self.winOverlayBtn = make_button(NSMakeRect(16, 160, 194, 34),
                                     @"오버레이 열기 (항상 위)",
                                     self,
                                     @selector(toggleOverlay:));
    self.winOverlayBtn.controlSize = NSControlSizeLarge;
    self.winOverlayBtn.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightSemibold];
    self.winOverlayBtn.bezelColor = [NSColor controlAccentColor];
    [root addSubview:self.winOverlayBtn];

    NSButton *openWebBtn = make_button(NSMakeRect(218, 160, 166, 34),
                                       @"브라우저로 열기",
                                       self,
                                       @selector(openTmoHelper:));
    openWebBtn.controlSize = NSControlSizeLarge;
    openWebBtn.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    [root addSubview:openWebBtn];

    // Overlay Quick Bar (Opacity + Click-through, always accessible even when click-through is ON)
    NSView *cardOv = make_card(NSMakeRect(16, 202, 368, 42));
    NSView *cOv = ((NSBox *)cardOv).contentView;

    NSTextField *alphaTitle = make_label(NSMakeRect(12, 12, 42, 18),
                                         @"투명도",
                                         [NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium],
                                         [NSColor secondaryLabelColor]);
    [cOv addSubview:alphaTitle];

    self.winOverlayAlphaSlider = [[NSSlider alloc] initWithFrame:NSMakeRect(56, 10, 140, 22)];
    self.winOverlayAlphaSlider.minValue = 0.40;
    self.winOverlayAlphaSlider.maxValue = 1.00;
    self.winOverlayAlphaSlider.doubleValue = self.overlayAlpha;
    self.winOverlayAlphaSlider.continuous = YES;
    self.winOverlayAlphaSlider.target = self;
    self.winOverlayAlphaSlider.action = @selector(overlayAlphaChanged:);
    [cOv addSubview:self.winOverlayAlphaSlider];

    self.winOverlayAlphaLabel = make_label(NSMakeRect(200, 12, 38, 18),
                                           [NSString stringWithFormat:@"%d%%", (int)llround(self.overlayAlpha * 100.0)],
                                           [NSFont monospacedDigitSystemFontOfSize:11.5 weight:NSFontWeightMedium],
                                           [NSColor secondaryLabelColor]);
    [cOv addSubview:self.winOverlayAlphaLabel];

    self.winOverlayClickThroughCheck = [[NSButton alloc] initWithFrame:NSMakeRect(246, 11, 114, 20)];
    [self.winOverlayClickThroughCheck setButtonType:NSButtonTypeSwitch];
    self.winOverlayClickThroughCheck.title = @"클릭 투과";
    self.winOverlayClickThroughCheck.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
    self.winOverlayClickThroughCheck.target = self;
    self.winOverlayClickThroughCheck.action = @selector(toggleOverlayClickThroughFromWindow:);
    [cOv addSubview:self.winOverlayClickThroughCheck];

    [root addSubview:cardOv];

    // Card 2: Settings & ⚒ PostChat
    NSView *card2 = make_card(NSMakeRect(16, 254, 368, 104));
    NSView *c2 = ((NSBox *)card2).contentView;

    self.winAutoChatCheck = [[NSButton alloc] initWithFrame:NSMakeRect(12, 10, 248, 20)];
    [self.winAutoChatCheck setButtonType:NSButtonTypeSwitch];
    self.winAutoChatCheck.title = @"⚒ 채팅 자동 입력";
    self.winAutoChatCheck.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    self.winAutoChatCheck.target = self;
    self.winAutoChatCheck.action = @selector(toggleAutoChatFromWindow:);
    [c2 addSubview:self.winAutoChatCheck];

    NSButton *axBtn = make_button(NSMakeRect(272, 8, 84, 24),
                                  @"권한 설정",
                                  self,
                                  @selector(openAccessibilitySettings:));
    axBtn.controlSize = NSControlSizeSmall;
    axBtn.font = [NSFont systemFontOfSize:11.0 weight:NSFontWeightMedium];
    [c2 addSubview:axBtn];

    self.winAutoChatSubLabel = make_label(NSMakeRect(30, 32, 326, 16),
                                          @"OFF · ⚒ 클릭 시 클립보드 복사 (Enter → Ctrl+V → Enter)",
                                          [NSFont systemFontOfSize:11.0],
                                          [NSColor secondaryLabelColor]);
    [c2 addSubview:self.winAutoChatSubLabel];

    self.winPostchatLabel = make_label(NSMakeRect(12, 51, 344, 16),
                                       @"최근 ⚒ 명령어: 없음",
                                       [NSFont systemFontOfSize:11.0],
                                       [NSColor tertiaryLabelColor]);
    [c2 addSubview:self.winPostchatLabel];

    self.winLoginCheck = [[NSButton alloc] initWithFrame:NSMakeRect(12, 74, 344, 20)];
    [self.winLoginCheck setButtonType:NSButtonTypeSwitch];
    self.winLoginCheck.title = @"Mac 로그인 시 자동 실행 (메뉴바 백그라운드)";
    self.winLoginCheck.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    self.winLoginCheck.target = self;
    self.winLoginCheck.action = @selector(toggleLoginItemFromWindow:);
    [c2 addSubview:self.winLoginCheck];

    [root addSubview:card2];

    // Card 3: Clears log
    NSView *card3 = make_card(NSMakeRect(16, 368, 368, 66));
    NSView *c3 = ((NSBox *)card3).contentView;

    self.winClearsLabel = make_label(NSMakeRect(12, 10, 344, 18),
                                     @"클리어 기록: 0회 (승리·세이브 자동 저장)",
                                     [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium],
                                     [NSColor labelColor]);
    [c3 addSubview:self.winClearsLabel];

    NSButton *openClearsBtn = make_button(NSMakeRect(12, 34, 168, 24),
                                          @"기록 열기 (clears.json)",
                                          self,
                                          @selector(openClearsLog:));
    openClearsBtn.controlSize = NSControlSizeSmall;
    [c3 addSubview:openClearsBtn];

    NSButton *saveClearBtn = make_button(NSMakeRect(188, 34, 168, 24),
                                         @"현재 판 수동 저장",
                                         self,
                                         @selector(triggerManualClear:));
    saveClearBtn.controlSize = NSControlSizeSmall;
    [c3 addSubview:saveClearBtn];

    [root addSubview:card3];

    // Footer buttons
    NSButton *mapDirBtn = make_button(NSMakeRect(16, 444, 106, 24),
                                      @"맵 폴더 열기",
                                      self,
                                      @selector(openMapsFolder:));
    mapDirBtn.controlSize = NSControlSizeSmall;
    [root addSubview:mapDirBtn];

    NSButton *rescanBtn = make_button(NSMakeRect(128, 444, 106, 24),
                                      @"오프셋 재스캔",
                                      self,
                                      @selector(triggerRescan:));
    rescanBtn.controlSize = NSControlSizeSmall;
    [root addSubview:rescanBtn];

    NSButton *quitBtn = make_button(NSMakeRect(300, 444, 84, 24),
                                    @"완전 종료",
                                    self,
                                    @selector(quitApp:));
    quitBtn.controlSize = NSControlSizeSmall;
    [root addSubview:quitBtn];

    self.panelWindow = win;
}

// MARK: - On-Demand WKWebView Floating Overlay

- (void)openOverlay {
    if (self.overlayPanel) {
        [self.overlayPanel orderFrontRegardless];
        [self syncOverlayControls];
        return;
    }

    NSRect frame = load_saved_overlay_frame();
    NSWindowStyleMask style = NSWindowStyleMaskTitled
                            | NSWindowStyleMaskClosable
                            | NSWindowStyleMaskResizable
                            | NSWindowStyleMaskUtilityWindow
                            | NSWindowStyleMaskNonactivatingPanel;
    NSPanel *panel = [[NSPanel alloc] initWithContentRect:frame
                                                styleMask:style
                                                  backing:NSBackingStoreBuffered
                                                    defer:NO];
    panel.floatingPanel = YES;
    panel.level = NSFloatingWindowLevel;
    panel.hidesOnDeactivate = NO;
    panel.becomesKeyOnlyIfNeeded = YES;
    panel.releasedWhenClosed = NO;
    panel.minSize = NSMakeSize(340.0, 320.0);
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                             | NSWindowCollectionBehaviorFullScreenAuxiliary;
    panel.alphaValue = self.overlayAlpha;
    panel.ignoresMouseEvents = self.overlayClickThrough;
    panel.delegate = self;

    NSRect contentBounds = panel.contentView.bounds;
    CGFloat barH = 30.0;

    // Slim top micro-toolbar (opacity slider + click-through + reload)
    NSView *topBar = [[NSView alloc] initWithFrame:NSMakeRect(0, contentBounds.size.height - barH, contentBounds.size.width, barH)];
    topBar.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;

    NSTextField *lbl = make_label(NSMakeRect(8, 6, 38, 17),
                                  @"투명도",
                                  [NSFont systemFontOfSize:11.0 weight:NSFontWeightMedium],
                                  [NSColor secondaryLabelColor]);
    [topBar addSubview:lbl];

    NSSlider *slider = [[NSSlider alloc] initWithFrame:NSMakeRect(48, 5, 110, 20)];
    slider.minValue = 0.40;
    slider.maxValue = 1.00;
    slider.doubleValue = self.overlayAlpha;
    slider.continuous = YES;
    slider.target = self;
    slider.action = @selector(overlayAlphaChanged:);
    [topBar addSubview:slider];
    self.overlayBarSlider = slider;

    NSTextField *pct = make_label(NSMakeRect(162, 6, 36, 17),
                                  [NSString stringWithFormat:@"%d%%", (int)llround(self.overlayAlpha * 100.0)],
                                  [NSFont monospacedDigitSystemFontOfSize:11.0 weight:NSFontWeightMedium],
                                  [NSColor secondaryLabelColor]);
    [topBar addSubview:pct];
    self.overlayBarAlphaLabel = pct;

    NSButton *ctBtn = make_button(NSMakeRect(contentBounds.size.width - 134, 4, 72, 22),
                                  @"클릭 투과",
                                  self,
                                  @selector(toggleOverlayClickThrough:));
    ctBtn.controlSize = NSControlSizeSmall;
    ctBtn.font = [NSFont systemFontOfSize:10.5 weight:NSFontWeightMedium];
    ctBtn.autoresizingMask = NSViewMinXMargin;
    [topBar addSubview:ctBtn];

    NSButton *reloadBtn = make_button(NSMakeRect(contentBounds.size.width - 58, 4, 50, 22),
                                      @"↻",
                                      self,
                                      @selector(reloadOverlay:));
    reloadBtn.controlSize = NSControlSizeSmall;
    reloadBtn.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
    reloadBtn.autoresizingMask = NSViewMinXMargin;
    [topBar addSubview:reloadBtn];

    [panel.contentView addSubview:topBar];

    // Native Apple WKWebView (allocated only on demand)
    WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
    cfg.websiteDataStore = [WKWebsiteDataStore defaultDataStore];
    WKWebView *wv = [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, contentBounds.size.width, contentBounds.size.height - barH)
                                       configuration:cfg];
    wv.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [wv loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:kTmoHelperURL]]];
    [panel.contentView addSubview:wv];

    self.overlayPanel = panel;
    self.overlayWebView = wv;

    [self syncOverlayControls];
    [panel orderFrontRegardless];
}

- (void)destroyOverlay {
    if (self.overlayPanel) {
        [[NSUserDefaults standardUserDefaults] setObject:NSStringFromRect(self.overlayPanel.frame)
                                                  forKey:kOverlayFramePrefKey];
        [self.overlayPanel orderOut:nil];
    }
    if (self.overlayWebView) {
        [self.overlayWebView stopLoading];
        [self.overlayWebView removeFromSuperview];
        self.overlayWebView = nil;
    }
    self.overlayBarSlider = nil;
    self.overlayBarAlphaLabel = nil;
    self.overlayPanel = nil;
    // Reset click-through to OFF when closed so reopening is always interactive
    self.overlayClickThrough = NO;
    [self syncOverlayControls];
}

- (void)syncOverlayControls {
    BOOL isOpen = (self.overlayPanel != nil);
    NSString *pctStr = [NSString stringWithFormat:@"%d%%", (int)llround(self.overlayAlpha * 100.0)];

    self.winOverlayBtn.title = isOpen ? @"오버레이 닫기 (메모리 해제)" : @"오버레이 열기 (항상 위)";
    self.overlayToggleMenuItem.title = isOpen ? @"오버레이 닫기 (메모리 해제)" : @"오버레이 열기 (게임 위 조합표)";

    self.winOverlayAlphaSlider.doubleValue = self.overlayAlpha;
    self.winOverlayAlphaLabel.stringValue = pctStr;
    if (self.overlayBarSlider) {
        self.overlayBarSlider.doubleValue = self.overlayAlpha;
    }
    if (self.overlayBarAlphaLabel) {
        self.overlayBarAlphaLabel.stringValue = pctStr;
    }

    NSControlStateValue ctState = self.overlayClickThrough ? NSControlStateValueOn : NSControlStateValueOff;
    self.winOverlayClickThroughCheck.state = ctState;
    self.overlayClickThroughMenuItem.state = ctState;
    self.overlayClickThroughMenuItem.title = self.overlayClickThrough
        ? @"오버레이 클릭 투과 (ON · 클릭해 해제)"
        : @"오버레이 클릭 투과 (OFF)";

    if (self.overlayPanel) {
        self.overlayPanel.alphaValue = self.overlayAlpha;
        self.overlayPanel.ignoresMouseEvents = self.overlayClickThrough;
        self.overlayPanel.title = self.overlayClickThrough
            ? @"ordr_helper_mac 오버레이 (클릭 투과 ON · 메뉴바/상태창에서 해제)"
            : @"ordr_helper_mac 오버레이 · TMO.GG";
    }
}

- (void)toggleOverlay:(id)sender {
    if (self.overlayPanel) {
        [self destroyOverlay];
    } else {
        [self openOverlay];
    }
}

- (void)overlayAlphaChanged:(id)sender {
    NSSlider *s = (NSSlider *)sender;
    double v = s.doubleValue;
    if (v < 0.40) v = 0.40;
    if (v > 1.00) v = 1.00;
    self.overlayAlpha = v;
    [[NSUserDefaults standardUserDefaults] setDouble:v forKey:kOverlayAlphaPrefKey];
    [self syncOverlayControls];
}

- (void)toggleOverlayClickThrough:(id)sender {
    self.overlayClickThrough = !self.overlayClickThrough;
    [self syncOverlayControls];
}

- (void)toggleOverlayClickThroughFromWindow:(id)sender {
    self.overlayClickThrough = (self.winOverlayClickThroughCheck.state == NSControlStateValueOn);
    [self syncOverlayControls];
}

- (void)reloadOverlay:(id)sender {
    if (self.overlayWebView) {
        [self.overlayWebView reload];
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

- (void)applyLoginItemState:(BOOL)enabled {
    NSControlStateValue st = enabled ? NSControlStateValueOn : NSControlStateValueOff;
    self.loginItem.state = st;
    self.winLoginCheck.state = st;
    self.loginItem.title = enabled
        ? @"Mac 로그인 시 자동 실행 (ON)"
        : @"Mac 로그인 시 자동 실행 (OFF)";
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
    BOOL ok = set_login_item_enabled(next);
    [self applyLoginItemState:ok ? next : is_login_item_installed()];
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

- (void)openTmoHelper:(id)sender {
    NSURL *url = [NSURL URLWithString:kTmoHelperURL];
    [[NSWorkspace sharedWorkspace] openURL:url];
}

- (void)openClearsLog:(id)sender {
    NSFileManager *fm = [NSFileManager defaultManager];
    NSString *dir = [NSHomeDirectory() stringByAppendingPathComponent:kClearsRelDir];
    NSString *file = [NSHomeDirectory() stringByAppendingPathComponent:kClearsRelPath];
    [fm createDirectoryAtPath:dir withIntermediateDirectories:YES attributes:nil error:nil];
    if (![fm fileExistsAtPath:file]) {
        [@"[]\n" writeToFile:file atomically:YES encoding:NSUTF8StringEncoding error:nil];
    }
    [[NSWorkspace sharedWorkspace] activateFileViewerSelectingURLs:@[ [NSURL fileURLWithPath:file] ]];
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
    [self destroyOverlay];
    if (g_on_quit) {
        g_on_quit();
    }
    [NSApp terminate:nil];
}

@end

void menubar_run(VoidCallback on_rescan,
                 VoidCallback on_quit,
                 BoolCallback on_autochat_changed,
                 VoidCallback on_manual_clear,
                 int32_t open_window_on_launch) {
    @autoreleasepool {
        g_on_rescan = on_rescan;
        g_on_quit = on_quit;
        g_on_autochat_changed = on_autochat_changed;
        g_on_manual_clear = on_manual_clear;
        g_open_window_on_launch = (open_window_on_launch != 0);

        NSApplication *app = [NSApplication sharedApplication];
        [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
        g_controller = [[OrdrMenuController alloc] init];
        app.delegate = g_controller;
        [app run];
    }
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

/// Waits up to `remainingAttempts * 40ms` for Warcraft III to become the frontmost active app
/// (handling macOS fullscreen Space transitions safely) before sending Return -> Ctrl+V -> Return.
/// Warcraft III's macOS CEditBox checks modifier bit 0x2 (Control = 0x40000 >> 17) for paste in
/// every keybinding configuration, so Ctrl+V works reliably regardless of macOS Command-key options.
/// Never posts keystrokes if Warcraft III fails to become active.
static void wait_and_type_in_wc3(NSRunningApplication *wc3, NSString *cmd, int remainingAttempts) {
    if (!wc3 || wc3.terminated) {
        if (g_controller) {
            [g_controller setPostchatText:
                [NSString stringWithFormat:@"최근 ⚒: %@ (워3 종료됨 → 클립보드 복사됨)", cmd]];
        }
        return;
    }
    if (wc3.active) {
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(45 * NSEC_PER_MSEC)),
                       dispatch_get_main_queue(), ^{
            if (!wc3.active) return;
            send_key_event(kKeyReturn, 0);
        });
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(120 * NSEC_PER_MSEC)),
                       dispatch_get_main_queue(), ^{
            if (!wc3.active) return;
            send_key_event(kKeyAnsiV, kCGEventFlagMaskControl);
        });
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(195 * NSEC_PER_MSEC)),
                       dispatch_get_main_queue(), ^{
            if (!wc3.active) return;
            send_key_event(kKeyReturn, 0);
            if (g_controller) {
                [g_controller setPostchatText:
                    [NSString stringWithFormat:@"최근 ⚒: %@ (워3 자동 입력됨)", cmd]];
            }
        });
        return;
    }
    if (remainingAttempts <= 0) {
        if (g_controller) {
            [g_controller setPostchatText:
                [NSString stringWithFormat:@"최근 ⚒: %@ (워3 포커스 실패 → 클립보드 복사됨)", cmd]];
        }
        return;
    }
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(40 * NSEC_PER_MSEC)),
                   dispatch_get_main_queue(), ^{
        wait_and_type_in_wc3(wc3, cmd, remainingAttempts - 1);
    });
}

/// Copies `utf8_cmd` to clipboard. If `want_auto_type != 0`, `wc3_pid > 0`, and macOS Accessibility
/// permission is granted, activates Warcraft III, verifies it is frontmost, and sends Return -> Ctrl+V -> Return asynchronously.
/// Returns 2 if auto-type was initiated, 1 if copied to clipboard only, 0 on invalid input.
int32_t menubar_post_chat(int32_t wc3_pid, const char *utf8_cmd, int32_t want_auto_type) {
    if (!utf8_cmd) return 0;
    @autoreleasepool {
        NSString *cmd = [NSString stringWithUTF8String:utf8_cmd];
        if (!cmd || cmd.length == 0) return 0;

        NSPasteboard *pb = [NSPasteboard generalPasteboard];
        [pb clearContents];
        [pb setString:cmd forType:NSPasteboardTypeString];

        BOOL trusted = AXIsProcessTrusted();
        BOOL hasUI = (g_controller != nil);
        BOOL willType = hasUI && (want_auto_type != 0) && (wc3_pid > 0) && trusted;

        if (hasUI) {
            dispatch_async(dispatch_get_main_queue(), ^{
                if (g_controller) {
                    if (willType) {
                        [g_controller setPostchatText:
                            [NSString stringWithFormat:@"최근 ⚒: %@ (워3 전환 중…)", cmd]];
                    } else if (want_auto_type != 0 && !trusted) {
                        [g_controller setPostchatText:
                            [NSString stringWithFormat:@"최근 ⚒: %@ (권한 없음 → 클립보드 복사됨)", cmd]];
                    } else {
                        [g_controller setPostchatText:
                            [NSString stringWithFormat:@"최근 ⚒: %@ (클립보드 복사됨)", cmd]];
                    }
                }

                if (willType) {
                    NSRunningApplication *wc3 =
                        [NSRunningApplication runningApplicationWithProcessIdentifier:(pid_t)wc3_pid];
                    if (wc3 && !wc3.terminated) {
                        [wc3 activateWithOptions:NSApplicationActivateAllWindows];
                        wait_and_type_in_wc3(wc3, cmd, 16);
                    } else if (g_controller) {
                        [g_controller setPostchatText:
                            [NSString stringWithFormat:@"최근 ⚒: %@ (워3 미실행 → 클립보드 복사됨)", cmd]];
                    }
                }
            });
        }

        return willType ? 2 : 1;
    }
}
