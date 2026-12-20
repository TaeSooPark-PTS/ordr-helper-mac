#import <ApplicationServices/ApplicationServices.h>
#import <Cocoa/Cocoa.h>

typedef void (*VoidCallback)(void);
typedef void (*BoolCallback)(int32_t);

static VoidCallback g_on_rescan = NULL;
static VoidCallback g_on_quit = NULL;
static BoolCallback g_on_autochat_changed = NULL;
static VoidCallback g_on_manual_clear = NULL;
static BOOL g_open_window_on_launch = YES;

static const CGKeyCode kKeyReturn = 0x24;
static const CGKeyCode kKeyAnsiV = 0x09;

static NSString *const kAutoChatPrefKey = @"ORDRHelperAutoChatEnabled";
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

// MARK: - Menu Bar + Native Mini Window Controller

@interface OrdrMenuController : NSObject <NSApplicationDelegate, NSWindowDelegate>
// Menu bar items
@property (strong) NSStatusItem *statusItem;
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
@property (strong) NSButton *winAutoChatCheck;
@property (strong) NSTextField *winAutoChatSubLabel;
@property (strong) NSTextField *winPostchatLabel;
@property (strong) NSButton *winLoginCheck;
@property (strong) NSTextField *winClearsLabel;
@end

static OrdrMenuController *g_controller = nil;

@implementation OrdrMenuController

- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    [self buildStatusBarMenu];
    [self buildMiniWindow];

    BOOL savedAuto = [[NSUserDefaults standardUserDefaults] boolForKey:kAutoChatPrefKey];
    [self applyAutoChatState:savedAuto notifyRust:YES];

    BOOL loginOn = is_login_item_installed();
    if (loginOn) {
        // Keep LaunchAgent executable path & --background arg up to date
        set_login_item_enabled(YES);
    }
    [self applyLoginItemState:loginOn];

    if (g_open_window_on_launch) {
        [self showWindow:nil];
    }
}

- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag {
    [self showWindow:nil];
    return YES;
}

- (BOOL)windowShouldClose:(NSWindow *)sender {
    // Keep bridge running silently in the menu bar when the user closes the window
    [sender orderOut:nil];
    return NO;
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
    NSRect frame = NSMakeRect(0, 0, 400, 434);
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
                                     @"v0.2.0",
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

    // Primary CTA button
    NSButton *openWebBtn = make_button(NSMakeRect(16, 160, 368, 34),
                                       @"TMO.GG 조합도우미 열기 (브라우저)",
                                       self,
                                       @selector(openTmoHelper:));
    openWebBtn.controlSize = NSControlSizeLarge;
    openWebBtn.font = [NSFont systemFontOfSize:13.0 weight:NSFontWeightSemibold];
    openWebBtn.bezelColor = [NSColor controlAccentColor];
    openWebBtn.keyEquivalent = @"\r";
    [root addSubview:openWebBtn];

    // Card 2: Settings & ⚒ PostChat
    NSView *card2 = make_card(NSMakeRect(16, 204, 368, 106));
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

    self.winPostchatLabel = make_label(NSMakeRect(12, 52, 344, 16),
                                       @"최근 ⚒ 명령어: 없음",
                                       [NSFont systemFontOfSize:11.0],
                                       [NSColor tertiaryLabelColor]);
    [c2 addSubview:self.winPostchatLabel];

    self.winLoginCheck = [[NSButton alloc] initWithFrame:NSMakeRect(12, 76, 344, 20)];
    [self.winLoginCheck setButtonType:NSButtonTypeSwitch];
    self.winLoginCheck.title = @"Mac 로그인 시 자동 실행 (메뉴바 백그라운드)";
    self.winLoginCheck.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightMedium];
    self.winLoginCheck.target = self;
    self.winLoginCheck.action = @selector(toggleLoginItemFromWindow:);
    [c2 addSubview:self.winLoginCheck];

    [root addSubview:card2];

    // Card 3: Clears log
    NSView *card3 = make_card(NSMakeRect(16, 320, 368, 66));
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
    NSButton *mapDirBtn = make_button(NSMakeRect(16, 396, 106, 24),
                                      @"맵 폴더 열기",
                                      self,
                                      @selector(openMapsFolder:));
    mapDirBtn.controlSize = NSControlSizeSmall;
    [root addSubview:mapDirBtn];

    NSButton *rescanBtn = make_button(NSMakeRect(128, 396, 106, 24),
                                      @"오프셋 재스캔",
                                      self,
                                      @selector(triggerRescan:));
    rescanBtn.controlSize = NSControlSizeSmall;
    [root addSubview:rescanBtn];

    NSButton *quitBtn = make_button(NSMakeRect(300, 396, 84, 24),
                                    @"완전 종료",
                                    self,
                                    @selector(quitApp:));
    quitBtn.controlSize = NSControlSizeSmall;
    [root addSubview:quitBtn];

    self.panelWindow = win;
}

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
    NSURL *url = [NSURL URLWithString:@"https://tmo.gg/g/ord/build-helper"];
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
