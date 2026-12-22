#import "menubar_internal.h"

static const CGFloat kOverlayFullMinW = 340.0;
static const CGFloat kOverlayFullMinH = 340.0;
static const CGFloat kOverlayHudMinW  = 320.0;
static const CGFloat kOverlayHudMinH  = 170.0;

static NSRect clamp_frame_to_screens(NSRect r) {
    NSArray<NSScreen *> *screens = [NSScreen screens];
    for (NSScreen *sc in screens) {
        NSRect vis = sc.visibleFrame;
        NSRect inter = NSIntersectionRect(r, vis);
        if (inter.size.width >= 120.0 && inter.size.height >= 80.0) {
            return r;
        }
    }
    NSScreen *main = [NSScreen mainScreen];
    NSRect vis = main ? main.visibleFrame : NSMakeRect(0, 0, 1440, 900);
    CGFloat w = MIN(r.size.width, vis.size.width - 20.0);
    CGFloat h = MIN(r.size.height, vis.size.height - 20.0);
    CGFloat x = NSMaxX(vis) - w - 18.0;
    CGFloat y = NSMaxY(vis) - h - 18.0;
    return NSMakeRect(x, y, w, h);
}

static NSRect load_saved_full_overlay_frame(void) {
    NSString *saved = [[NSUserDefaults standardUserDefaults] stringForKey:kOverlayFramePrefKey];
    if (saved && saved.length > 0) {
        NSRect r = NSRectFromString(saved);
        if (r.size.width >= kOverlayFullMinW && r.size.height >= kOverlayFullMinH) {
            return clamp_frame_to_screens(r);
        }
    }
    NSScreen *screen = [NSScreen mainScreen];
    NSRect vis = screen ? screen.visibleFrame : NSMakeRect(0, 0, 1440, 900);
    CGFloat w = 540.0;
    CGFloat h = MIN(740.0, vis.size.height - 40.0);
    CGFloat x = NSMaxX(vis) - w - 18.0;
    CGFloat y = NSMaxY(vis) - h - 18.0;
    return NSMakeRect(x, y, w, h);
}

static NSRect load_saved_hud_overlay_frame(void) {
    NSString *saved = [[NSUserDefaults standardUserDefaults] stringForKey:kOverlayHudFramePrefKey];
    if (saved && saved.length > 0) {
        NSRect r = NSRectFromString(saved);
        if (r.size.width >= kOverlayHudMinW && r.size.height >= kOverlayHudMinH) {
            return clamp_frame_to_screens(r);
        }
    }
    NSScreen *screen = [NSScreen mainScreen];
    NSRect vis = screen ? screen.visibleFrame : NSMakeRect(0, 0, 1440, 900);
    CGFloat w = 410.0;
    CGFloat h = 285.0;
    CGFloat x = NSMaxX(vis) - w - 18.0;
    CGFloat y = NSMaxY(vis) - h - 18.0;
    return NSMakeRect(x, y, w, h);
}

@implementation OrdrMenuController (Overlay)

// MARK: - On-Demand WKWebView Floating Overlay (Full & Compact HUD Modes)

- (void)saveCurrentOverlayFrame {
    if (!self.overlayPanel) return;
    NSString *key = self.overlayHudMode ? kOverlayHudFramePrefKey : kOverlayFramePrefKey;
    [[NSUserDefaults standardUserDefaults] setObject:NSStringFromRect(self.overlayPanel.frame)
                                              forKey:key];
}

- (void)layoutOverlaySubviewsForMode {
    if (!self.overlayPanel || !self.overlayWebView) return;
    NSRect contentBounds = self.overlayPanel.contentView.bounds;
    CGFloat bar1H = 28.0;
    CGFloat bar2H = self.overlayHudMode ? 0.0 : 26.0;
    CGFloat totalTopH = bar1H + bar2H;

    if (self.overlayQuickBarContainer) {
        self.overlayQuickBarContainer.hidden = self.overlayHudMode;
        self.overlayQuickBarContainer.frame = NSMakeRect(8, contentBounds.size.height - bar1H - 26.0, contentBounds.size.width - 16, 26.0);
        if (!self.overlayHudMode) {
            [self populateQuickButtonsInContainer:self.overlayQuickBarContainer height:24.0];
        }
    }
    self.overlayWebView.frame = NSMakeRect(0, 0, contentBounds.size.width, MAX(80.0, contentBounds.size.height - totalTopH));
}

- (void)openOverlay {
    if (self.overlayPanel) {
        [self.overlayPanel orderFrontRegardless];
        [self syncOverlayControls];
        return;
    }

    BOOL hud = self.overlayHudMode;
    NSRect frame = hud ? load_saved_hud_overlay_frame() : load_saved_full_overlay_frame();
    NSWindowStyleMask style = NSWindowStyleMaskTitled
                            | NSWindowStyleMaskClosable
                            | NSWindowStyleMaskResizable
                            | NSWindowStyleMaskUtilityWindow
                            | NSWindowStyleMaskNonactivatingPanel;
    NSPanel *panel = [[NSPanel alloc] initWithContentRect:frame
                                                styleMask:style
                                                  backing:NSBackingStoreBuffered
                                                    defer:NO];
    // Restore exact outer panel.frame before attaching delegate so titlebar height never accumulates.
    [panel setFrame:frame display:NO];
    panel.floatingPanel = YES;
    panel.level = NSFloatingWindowLevel;
    panel.hidesOnDeactivate = NO;
    panel.becomesKeyOnlyIfNeeded = YES;
    panel.releasedWhenClosed = NO;
    panel.minSize = hud ? NSMakeSize(kOverlayHudMinW, kOverlayHudMinH)
                        : NSMakeSize(kOverlayFullMinW, kOverlayFullMinH);
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                             | NSWindowCollectionBehaviorFullScreenAuxiliary;
    panel.alphaValue = self.overlayAlpha;
    panel.ignoresMouseEvents = self.overlayClickThrough;
    panel.delegate = self;

    NSRect contentBounds = panel.contentView.bounds;
    CGFloat bar1H = 28.0;
    CGFloat bar2H = hud ? 0.0 : 26.0;
    CGFloat totalTopH = bar1H + bar2H;

    // Row 1: Compact Opacity slider + HUD mode toggle (⌥⌘G) + Click-Through (⌥⌘T) + Reload
    NSView *topBar = [[NSView alloc] initWithFrame:NSMakeRect(0, contentBounds.size.height - bar1H, contentBounds.size.width, bar1H)];
    topBar.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;

    NSTextField *lbl = make_label(NSMakeRect(8, 5, 16, 17),
                                  @"◐",
                                  [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium],
                                  [NSColor secondaryLabelColor]);
    [topBar addSubview:lbl];
    self.overlayBarAlphaTitle = lbl;

    NSSlider *slider = [[NSSlider alloc] initWithFrame:NSMakeRect(24, 4, 78, 20)];
    slider.minValue = 0.40;
    slider.maxValue = 1.00;
    slider.doubleValue = self.overlayAlpha;
    slider.continuous = YES;
    slider.target = self;
    slider.action = @selector(overlayAlphaChanged:);
    [topBar addSubview:slider];
    self.overlayBarSlider = slider;

    NSTextField *pct = make_label(NSMakeRect(105, 5, 34, 17),
                                  [NSString stringWithFormat:@"%d%%", (int)llround(self.overlayAlpha * 100.0)],
                                  [NSFont monospacedDigitSystemFontOfSize:10.5 weight:NSFontWeightMedium],
                                  [NSColor secondaryLabelColor]);
    [topBar addSubview:pct];
    self.overlayBarAlphaLabel = pct;

    NSButton *hudBtn = make_button(NSMakeRect(contentBounds.size.width - 172, 3, 56, 22),
                                   hud ? ordr_tr(@"전체", @"Full", @"通常", @"完整") : @"HUD",
                                   self,
                                   @selector(toggleOverlayHudMode:));
    hudBtn.controlSize = NSControlSizeSmall;
    hudBtn.font = [NSFont systemFontOfSize:10.5 weight:NSFontWeightSemibold];
    hudBtn.autoresizingMask = NSViewMinXMargin;
    [topBar addSubview:hudBtn];
    self.overlayBarHudBtn = hudBtn;

    NSButton *ctBtn = make_button(NSMakeRect(contentBounds.size.width - 112, 3, 72, 22),
                                  ordr_tr(@"투과 ⌥⌘T", @"Pass", @"透過", @"穿透"),
                                  self,
                                  @selector(toggleOverlayClickThrough:));
    ctBtn.controlSize = NSControlSizeSmall;
    ctBtn.font = [NSFont systemFontOfSize:10.0 weight:NSFontWeightMedium];
    ctBtn.autoresizingMask = NSViewMinXMargin;
    [topBar addSubview:ctBtn];
    self.overlayBarClickThroughBtn = ctBtn;

    NSButton *reloadBtn = make_button(NSMakeRect(contentBounds.size.width - 36, 3, 30, 22),
                                      @"↻",
                                      self,
                                      @selector(reloadOverlay:));
    reloadBtn.controlSize = NSControlSizeSmall;
    reloadBtn.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
    reloadBtn.autoresizingMask = NSViewMinXMargin;
    [topBar addSubview:reloadBtn];
    [panel.contentView addSubview:topBar];

    // Row 2: Quick chat macro bar right inside overlay (hidden in Compact HUD mode)
    OrdrFlippedView *quickRow = [[OrdrFlippedView alloc] initWithFrame:NSMakeRect(8, contentBounds.size.height - bar1H - 26.0, contentBounds.size.width - 16, 26.0)];
    quickRow.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;
    quickRow.hidden = hud;
    [panel.contentView addSubview:quickRow];
    self.overlayQuickBarContainer = quickRow;

    // Main native WKWebView (allocated only on demand) + Web->Native HUD sync handler
    WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
    cfg.websiteDataStore = [WKWebsiteDataStore defaultDataStore];
    [cfg.userContentController addScriptMessageHandler:self name:@"ordrHud"];
    WKWebView *wv = [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, contentBounds.size.width, MAX(80.0, contentBounds.size.height - totalTopH))
                                       configuration:cfg];
    wv.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    NSString *urlStr = hud ? [kLocalHelperURL stringByAppendingString:@"#hud"] : kLocalHelperURL;
    [wv loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:urlStr]]];
    [panel.contentView addSubview:wv];

    self.overlayPanel = panel;
    self.overlayWebView = wv;

    [self rebuildQuickCommandButtons];
    [self syncOverlayControls];
    [panel orderFrontRegardless];
}

- (void)destroyOverlay {
    if (self.overlayPanel) {
        [self saveCurrentOverlayFrame];
        [self.overlayPanel orderOut:nil];
    }
    if (self.overlayWebView) {
        [self.overlayWebView.configuration.userContentController removeScriptMessageHandlerForName:@"ordrHud"];
        [self.overlayWebView stopLoading];
        [self.overlayWebView removeFromSuperview];
        self.overlayWebView = nil;
    }
    self.overlayBarSlider = nil;
    self.overlayBarAlphaLabel = nil;
    self.overlayBarAlphaTitle = nil;
    self.overlayBarHudBtn = nil;
    self.overlayBarClickThroughBtn = nil;
    self.overlayQuickBarContainer = nil;
    self.overlayPanel = nil;
    self.overlayClickThrough = NO;
    [self syncOverlayControls];
}

// Web -> Native bidirectional HUD sync (validated for mainFrame + loopback origin)
- (void)userContentController:(WKUserContentController *)userContentController
      didReceiveScriptMessage:(WKScriptMessage *)message {
    (void)userContentController;
    if (![message.name isEqualToString:@"ordrHud"]) return;
    if (!message.frameInfo.isMainFrame) return;
    NSString *host = message.frameInfo.securityOrigin.host;
    if (!([host isEqualToString:@"127.0.0.1"] || [host isEqualToString:@"localhost"])) return;
    if (![message.body isKindOfClass:[NSNumber class]]) return;
    BOOL wantHud = [(NSNumber *)message.body boolValue];
    [self setOverlayHudMode:wantHud syncWeb:NO];
}

- (void)setOverlayHudMode:(BOOL)hud syncWeb:(BOOL)syncWeb {
    if (!self.overlayPanel) {
        self.overlayHudMode = hud;
        [[NSUserDefaults standardUserDefaults] setBool:hud forKey:kOverlayHudModePrefKey];
        [self openOverlay];
        return;
    }
    if (self.overlayHudMode == hud) {
        [self syncOverlayControls];
        return;
    }

    // Persist the outgoing mode's frame cleanly before resizing to the target mode's frame.
    [self saveCurrentOverlayFrame];

    self.overlayHudMode = hud;
    [[NSUserDefaults standardUserDefaults] setBool:hud forKey:kOverlayHudModePrefKey];

    self.overlaySwitchingMode = YES;
    self.overlayPanel.minSize = hud ? NSMakeSize(kOverlayHudMinW, kOverlayHudMinH)
                                    : NSMakeSize(kOverlayFullMinW, kOverlayFullMinH);
    NSRect targetFrame = hud ? load_saved_hud_overlay_frame() : load_saved_full_overlay_frame();
    [self.overlayPanel setFrame:targetFrame display:YES animate:NO];
    [self layoutOverlaySubviewsForMode];
    self.overlaySwitchingMode = NO;

    if (syncWeb && self.overlayWebView) {
        NSString *js = hud
            ? @"window.location.hash='#hud';"
            : @"if(window.location.search.indexOf('hud=1')>=0){history.replaceState(null,'',window.location.pathname);}window.location.hash='';";
        [self.overlayWebView evaluateJavaScript:js completionHandler:nil];
    }
    [self syncOverlayControls];
    [self.overlayPanel orderFrontRegardless];
}

- (void)toggleOverlayHudMode:(id)sender {
    (void)sender;
    if (!self.overlayPanel) {
        [self setOverlayHudMode:YES syncWeb:YES];
    } else {
        [self setOverlayHudMode:!self.overlayHudMode syncWeb:YES];
    }
}

- (void)syncOverlayControls {
    BOOL isOpen = (self.overlayPanel != nil);
    BOOL isHud = self.overlayHudMode;
    NSString *pctStr = [NSString stringWithFormat:@"%d%%", (int)llround(self.overlayAlpha * 100.0)];

    self.winOverlayBtn.title = isOpen
        ? ordr_tr(@"닫기 (⌥⌘O)", @"Close (⌥⌘O)", @"閉じる (⌥⌘O)", @"关闭 (⌥⌘O)")
        : ordr_tr(@"오버레이 (⌥⌘O)", @"Overlay (⌥⌘O)", @"オーバーレイ", @"悬浮窗 (⌥⌘O)");
    self.winHudBtn.title = (isOpen && isHud)
        ? ordr_tr(@"전체 (⌥⌘G)", @"Full (⌥⌘G)", @"通常 (⌥⌘G)", @"完整 (⌥⌘G)")
        : @"HUD (⌥⌘G)";

    self.overlayToggleMenuItem.title = isOpen
        ? ordr_tr(@"오버레이 닫기 (⌥⌘O)", @"Close Overlay (⌥⌘O)", @"オーバーレイを閉じる (⌥⌘O)", @"关闭悬浮窗 (⌥⌘O)")
        : ordr_tr(@"오버레이 열기 (⌥⌘O)", @"Open Overlay (⌥⌘O)", @"オーバーレイを開く (⌥⌘O)", @"打开悬浮窗 (⌥⌘O)");
    self.overlayHudMenuItem.state = (isOpen && isHud) ? NSControlStateValueOn : NSControlStateValueOff;
    self.overlayHudMenuItem.title = (isOpen && isHud)
        ? ordr_tr(@"컴팩트 HUD 모드 (ON · ⌥⌘G로 전체 전환)",
                  @"Compact HUD Mode (ON · ⌥⌘G for Full)",
                  @"コンパクトHUD (ON · ⌥⌘Gで通常表示)",
                  @"迷你 HUD 模式 (开 · ⌥⌘G切换完整)")
        : ordr_tr(@"컴팩트 HUD 모드 (⌥⌘G)",
                  @"Compact HUD Mode (⌥⌘G)",
                  @"コンパクトHUD (⌥⌘G)",
                  @"迷你 HUD 模式 (⌥⌘G)");

    self.winOverlayAlphaSlider.doubleValue = self.overlayAlpha;
    self.winOverlayAlphaLabel.stringValue = pctStr;
    if (self.overlayBarSlider) {
        self.overlayBarSlider.doubleValue = self.overlayAlpha;
    }
    if (self.overlayBarAlphaLabel) {
        self.overlayBarAlphaLabel.stringValue = pctStr;
    }
    if (self.overlayBarHudBtn) {
        self.overlayBarHudBtn.title = isHud
            ? ordr_tr(@"전체", @"Full", @"通常", @"完整")
            : @"HUD";
    }
    if (self.overlayBarClickThroughBtn) {
        self.overlayBarClickThroughBtn.title = ordr_tr(@"투과 ⌥⌘T", @"Pass", @"透過", @"穿透");
    }

    NSControlStateValue ctState = self.overlayClickThrough ? NSControlStateValueOn : NSControlStateValueOff;
    self.winOverlayClickThroughCheck.state = ctState;
    self.overlayClickThroughMenuItem.state = ctState;
    self.overlayClickThroughMenuItem.title = self.overlayClickThrough
        ? ordr_tr(@"오버레이 클릭 투과 (ON · ⌥⌘T로 해제)",
                  @"Overlay Click-Through (ON · ⌥⌘T to disable)",
                  @"クリック透過 (ON · ⌥⌘Tで解除)",
                  @"悬浮窗鼠标穿透 (开 · ⌥⌘T关闭)")
        : ordr_tr(@"오버레이 클릭 투과 (OFF · ⌥⌘T)",
                  @"Overlay Click-Through (OFF · ⌥⌘T)",
                  @"クリック透過 (OFF · ⌥⌘T)",
                  @"悬浮窗鼠标穿透 (关 · ⌥⌘T)");

    if (self.overlayPanel) {
        self.overlayPanel.alphaValue = self.overlayAlpha;
        self.overlayPanel.ignoresMouseEvents = self.overlayClickThrough;
        if (isHud) {
            self.overlayPanel.title = self.overlayClickThrough
                ? ordr_tr(@"ORDR HUD (클릭 투과 ON · ⌥⌘T)",
                          @"ORDR HUD (Click-Through ON · ⌥⌘T)",
                          @"ORDR HUD (透過ON · ⌥⌘T)",
                          @"ORDR HUD (穿透已开 · ⌥⌘T)")
                : ordr_tr(@"ORDR 컴팩트 HUD (⌥⌘G 전체 · ⌥⌘O 닫기)",
                          @"ORDR Compact HUD (⌥⌘G Full · ⌥⌘O Close)",
                          @"ORDR HUD (⌥⌘G通常 · ⌥⌘O閉じる)",
                          @"ORDR 迷你 HUD (⌥⌘G完整 · ⌥⌘O关闭)");
        } else {
            self.overlayPanel.title = self.overlayClickThrough
                ? ordr_tr(@"ordr_helper_mac 로컬 조합도우미 (클릭 투과 ON · ⌥⌘T로 해제)",
                          @"ordr_helper_mac Mix Helper (Click-Through ON · ⌥⌘T)",
                          @"ordr_helper_mac 組み合わせヘルパー (透過ON · ⌥⌘Tで解除)",
                          @"ordr_helper_mac 合成助手 (鼠标穿透已开 · ⌥⌘T关闭)")
                : ordr_tr(@"ordr_helper_mac 로컬 조합도우미 (⌥⌘O 닫기)",
                          @"ordr_helper_mac Mix Helper (⌥⌘O to close)",
                          @"ordr_helper_mac 組み合わせヘルパー (⌥⌘Oで閉じる)",
                          @"ordr_helper_mac 合成助手 (⌥⌘O关闭)");
        }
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

@end
