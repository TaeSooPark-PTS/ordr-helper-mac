#import "menubar_internal.h"

static NSRect load_saved_overlay_frame(void) {
    NSString *saved = [[NSUserDefaults standardUserDefaults] stringForKey:kOverlayFramePrefKey];
    if (saved && saved.length > 0) {
        NSRect r = NSRectFromString(saved);
        if (r.size.width >= 340 && r.size.height >= 340) {
            return r;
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

@implementation OrdrMenuController (Overlay)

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
    panel.minSize = NSMakeSize(340.0, 340.0);
    panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces
                             | NSWindowCollectionBehaviorFullScreenAuxiliary;
    panel.alphaValue = self.overlayAlpha;
    panel.ignoresMouseEvents = self.overlayClickThrough;
    panel.delegate = self;

    NSRect contentBounds = panel.contentView.bounds;
    CGFloat bar1H = 28.0;
    CGFloat bar2H = 26.0;
    CGFloat totalTopH = bar1H + bar2H;

    // Row 1: Opacity slider + Click-Through (⌥⌘T) + Reload
    NSView *topBar = [[NSView alloc] initWithFrame:NSMakeRect(0, contentBounds.size.height - bar1H, contentBounds.size.width, bar1H)];
    topBar.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;

    NSTextField *lbl = make_label(NSMakeRect(8, 5, 48, 17),
                                  ordr_tr(@"투명도", @"Opacity", @"透明度", @"透明度"),
                                  [NSFont systemFontOfSize:11.0 weight:NSFontWeightMedium],
                                  [NSColor secondaryLabelColor]);
    [topBar addSubview:lbl];
    self.overlayBarAlphaTitle = lbl;

    NSSlider *slider = [[NSSlider alloc] initWithFrame:NSMakeRect(58, 4, 102, 20)];
    slider.minValue = 0.40;
    slider.maxValue = 1.00;
    slider.doubleValue = self.overlayAlpha;
    slider.continuous = YES;
    slider.target = self;
    slider.action = @selector(overlayAlphaChanged:);
    [topBar addSubview:slider];
    self.overlayBarSlider = slider;

    NSTextField *pct = make_label(NSMakeRect(164, 5, 36, 17),
                                  [NSString stringWithFormat:@"%d%%", (int)llround(self.overlayAlpha * 100.0)],
                                  [NSFont monospacedDigitSystemFontOfSize:11.0 weight:NSFontWeightMedium],
                                  [NSColor secondaryLabelColor]);
    [topBar addSubview:pct];
    self.overlayBarAlphaLabel = pct;

    NSButton *ctBtn = make_button(NSMakeRect(contentBounds.size.width - 166, 3, 110, 22),
                                  ordr_tr(@"투과 (⌥⌘T)", @"Pass (⌥⌘T)", @"透過 (⌥⌘T)", @"穿透 (⌥⌘T)"),
                                  self,
                                  @selector(toggleOverlayClickThrough:));
    ctBtn.controlSize = NSControlSizeSmall;
    ctBtn.font = [NSFont systemFontOfSize:10.5 weight:NSFontWeightMedium];
    ctBtn.autoresizingMask = NSViewMinXMargin;
    [topBar addSubview:ctBtn];
    self.overlayBarClickThroughBtn = ctBtn;

    NSButton *reloadBtn = make_button(NSMakeRect(contentBounds.size.width - 52, 3, 44, 22),
                                      @"↻",
                                      self,
                                      @selector(reloadOverlay:));
    reloadBtn.controlSize = NSControlSizeSmall;
    reloadBtn.font = [NSFont systemFontOfSize:12.0 weight:NSFontWeightMedium];
    reloadBtn.autoresizingMask = NSViewMinXMargin;
    [topBar addSubview:reloadBtn];
    [panel.contentView addSubview:topBar];

    // Row 2: Quick chat macro bar right inside overlay
    OrdrFlippedView *quickRow = [[OrdrFlippedView alloc] initWithFrame:NSMakeRect(8, contentBounds.size.height - totalTopH, contentBounds.size.width - 16, bar2H)];
    quickRow.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;
    [panel.contentView addSubview:quickRow];
    self.overlayQuickBarContainer = quickRow;

    // Main native WKWebView (allocated only on demand)
    WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
    cfg.websiteDataStore = [WKWebsiteDataStore defaultDataStore];
    WKWebView *wv = [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, contentBounds.size.width, contentBounds.size.height - totalTopH)
                                       configuration:cfg];
    wv.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [wv loadRequest:[NSURLRequest requestWithURL:[NSURL URLWithString:kLocalHelperURL]]];
    [panel.contentView addSubview:wv];

    self.overlayPanel = panel;
    self.overlayWebView = wv;

    [self rebuildQuickCommandButtons];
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
    self.overlayBarAlphaTitle = nil;
    self.overlayBarClickThroughBtn = nil;
    self.overlayQuickBarContainer = nil;
    self.overlayPanel = nil;
    self.overlayClickThrough = NO;
    [self syncOverlayControls];
}

- (void)syncOverlayControls {
    BOOL isOpen = (self.overlayPanel != nil);
    NSString *pctStr = [NSString stringWithFormat:@"%d%%", (int)llround(self.overlayAlpha * 100.0)];

    self.winOverlayBtn.title = isOpen
        ? ordr_tr(@"오버레이 닫기 (⌥⌘O)", @"Close Overlay (⌥⌘O)", @"オーバーレイを閉じる (⌥⌘O)", @"关闭悬浮窗 (⌥⌘O)")
        : ordr_tr(@"오버레이 열기 (⌥⌘O)", @"Open Overlay (⌥⌘O)", @"オーバーレイを開く (⌥⌘O)", @"打开悬浮窗 (⌥⌘O)");
    self.overlayToggleMenuItem.title = self.winOverlayBtn.title;

    self.winOverlayAlphaSlider.doubleValue = self.overlayAlpha;
    self.winOverlayAlphaLabel.stringValue = pctStr;
    if (self.overlayBarSlider) {
        self.overlayBarSlider.doubleValue = self.overlayAlpha;
    }
    if (self.overlayBarAlphaLabel) {
        self.overlayBarAlphaLabel.stringValue = pctStr;
    }
    if (self.overlayBarAlphaTitle) {
        self.overlayBarAlphaTitle.stringValue = ordr_tr(@"투명도", @"Opacity", @"透明度", @"透明度");
    }
    if (self.overlayBarClickThroughBtn) {
        self.overlayBarClickThroughBtn.title = ordr_tr(@"투과 (⌥⌘T)", @"Pass (⌥⌘T)", @"透過 (⌥⌘T)", @"穿透 (⌥⌘T)");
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
