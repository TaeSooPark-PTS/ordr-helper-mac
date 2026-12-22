#import "menubar_internal.h"

// Save backup FFI (src/main.rs). Calls wait for file I/O, so they never run on the main thread.
char *ordr_saves_snapshot_json(void);
char *ordr_saves_refresh_json(void);
char *ordr_saves_backup_now(void);
char *ordr_saves_restore(const char *backup_id);
int32_t ordr_saves_set_auto_backup(int32_t enabled);
char *ordr_saves_set_mirror_dir(const char *path_or_null);
void ordr_free_str(char *ptr);

/// Local operations and snapshots of the current state.
static dispatch_queue_t saves_queue(void) {
    static dispatch_queue_t queue;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        queue = dispatch_queue_create("com.ordrhelper.mac.saves", DISPATCH_QUEUE_SERIAL);
    });
    return queue;
}

/// Operations that may read or write the extra folder. A stalled drive only holds up this queue.
static dispatch_queue_t saves_mirror_queue(void) {
    static dispatch_queue_t queue;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        queue = dispatch_queue_create("com.ordrhelper.mac.saves-mirror", DISPATCH_QUEUE_SERIAL);
    });
    return queue;
}

static NSDictionary *take_json(char *raw) {
    if (!raw) return @{};
    NSData *data = [NSData dataWithBytes:raw length:strlen(raw)];
    ordr_free_str(raw);
    id obj = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    return [obj isKindOfClass:NSDictionary.class] ? obj : @{};
}

static NSString *json_str(NSDictionary *d, NSString *key) {
    id v = d[key];
    return [v isKindOfClass:NSString.class] ? v : @"";
}

static long long json_num(NSDictionary *d, NSString *key) {
    id v = d[key];
    return [v isKindOfClass:NSNumber.class] ? [v longLongValue] : 0;
}

static NSArray<NSDictionary *> *json_rows(NSDictionary *d, NSString *key) {
    id v = d[key];
    return [v isKindOfClass:NSArray.class] ? v : @[];
}

static NSString *local_time(long long unix_secs) {
    if (unix_secs <= 0) return @"-";
    static NSDateFormatter *fmt;
    if (!fmt) {
        fmt = [[NSDateFormatter alloc] init];
        fmt.locale = [NSLocale localeWithLocaleIdentifier:@"en_US_POSIX"];
        fmt.dateFormat = @"yyyy-MM-dd HH:mm:ss";
    }
    return [fmt stringFromDate:[NSDate dateWithTimeIntervalSince1970:(NSTimeInterval)unix_secs]];
}

static NSString *kind_label(NSString *kind) {
    if ([kind isEqualToString:@"manual"]) return ordr_tr(@"수동", @"Manual", @"手動", @"手动");
    if ([kind isEqualToString:@"pre_restore"]) return ordr_tr(@"복구 전", @"Pre-restore", @"復元前", @"恢复前");
    return ordr_tr(@"자동", @"Auto", @"自動", @"自动");
}

static NSString *source_label(NSString *source) {
    if ([source isEqualToString:@"both"]) return ordr_tr(@"양쪽", @"Both", @"両方", @"两处");
    if ([source isEqualToString:@"mirror"]) return ordr_tr(@"추가 폴더", @"Extra folder", @"追加フォルダ", @"额外文件夹");
    return ordr_tr(@"로컬", @"Local", @"ローカル", @"本地");
}

static NSButton *small_button(NSRect frame, NSString *title, id target, SEL action) {
    NSButton *btn = make_button(frame, title, target, action);
    btn.controlSize = NSControlSizeSmall;
    btn.font = [NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium];
    return btn;
}

/// Own table source: the controller's table methods belong to the clear history window.
@interface OrdrSavesTableSource : NSObject <NSTableViewDataSource, NSTableViewDelegate>
@property (copy) NSArray<NSDictionary *> *rows;
@property (copy) void (^onSelection)(void);
@end

@implementation OrdrSavesTableSource

- (NSInteger)numberOfRowsInTableView:(NSTableView *)tableView {
    return (NSInteger)self.rows.count;
}

- (void)tableViewSelectionDidChange:(NSNotification *)notification {
    if (self.onSelection) self.onSelection();
}

- (NSView *)tableView:(NSTableView *)tableView viewForTableColumn:(NSTableColumn *)column row:(NSInteger)row {
    if (row < 0 || (NSUInteger)row >= self.rows.count) return nil;
    NSDictionary *b = self.rows[row];
    NSString *cid = column.identifier;
    NSString *text = @"";
    if ([cid isEqualToString:@"date"]) text = local_time(json_num(b, @"backedUpUnix"));
    else if ([cid isEqualToString:@"account"]) text = json_str(b, @"profileName");
    else if ([cid isEqualToString:@"kind"]) {
        text = kind_label(json_str(b, @"kind"));
        if (!json_num(b, @"complete")) text = [@"⚠ " stringByAppendingString:text];
    } else if ([cid isEqualToString:@"source"]) text = source_label(json_str(b, @"source"));
    else if ([cid isEqualToString:@"size"]) {
        text = [NSString stringWithFormat:@"%lld%@ · %@", json_num(b, @"fileCount"),
                ordr_tr(@"개", @" files", @"件", @"个"),
                [NSByteCountFormatter stringFromByteCount:json_num(b, @"totalBytes")
                                               countStyle:NSByteCountFormatterCountStyleFile]];
    }
    NSTextField *cell = [tableView makeViewWithIdentifier:cid owner:self];
    if (!cell) {
        cell = make_label(NSMakeRect(0, 0, column.width, 20), @"", [NSFont systemFontOfSize:11.5], NSColor.labelColor);
        cell.identifier = cid;
    }
    cell.stringValue = text;
    cell.toolTip = text;
    return cell;
}

@end

@implementation OrdrMenuController (Saves)

// MARK: - Native Save Backup Manager Window

- (void)buildSavesWindowIfNeeded {
    if (self.savesWindow) return;

    const CGFloat W = 680, H = 480, IW = W - 32;
    NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable;
    NSWindow *win = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, W, H)
                                                styleMask:style
                                                  backing:NSBackingStoreBuffered
                                                    defer:NO];
    win.title = ordr_tr(@"ordr_helper_mac · 세이브 · 백업 관리",
                        @"ordr_helper_mac · Save Backup Manager",
                        @"ordr_helper_mac · セーブ・バックアップ管理",
                        @"ordr_helper_mac · 存档与备份管理");
    win.contentMinSize = NSMakeSize(640, 400);
    win.releasedWhenClosed = NO;
    win.delegate = self;
    [win center];
    NSView *root = win.contentView;
    NSFont *titleFont = [NSFont systemFontOfSize:12.0 weight:NSFontWeightSemibold];
    NSFont *textFont = [NSFont systemFontOfSize:11.5];

    // Card 1: detected save sets
    NSView *card1 = make_card(NSMakeRect(16, H - 100, IW, 88));
    card1.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;
    NSView *c1 = ((NSBox *)card1).contentView;
    NSTextField *title1 = make_label(NSMakeRect(12, 11, 270, 18),
                                     ordr_tr(@"감지된 원랜디 세이브 상태", @"Detected ORDR Saves", @"検出した ORDR セーブ", @"检测到的 ORDR 存档"),
                                     titleFont, NSColor.labelColor);
    [c1 addSubview:title1];

    self.savesAutoCheck = [NSButton checkboxWithTitle:@"" target:self action:@selector(toggleSavesAutoBackup:)];
    self.savesAutoCheck.frame = NSMakeRect(IW - 314, 10, 180, 20);
    self.savesAutoCheck.font = [NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium];
    self.savesAutoCheck.autoresizingMask = NSViewMinXMargin;
    [c1 addSubview:self.savesAutoCheck];

    NSButton *nowBtn = small_button(NSMakeRect(IW - 128, 8, 116, 24),
                                    ordr_tr(@"지금 백업", @"Back Up Now", @"今すぐ保存", @"立即备份"),
                                    self, @selector(backupSavesNow:));
    nowBtn.autoresizingMask = NSViewMinXMargin;
    [c1 addSubview:nowBtn];

    self.savesProfileLabel = make_label(NSMakeRect(12, 38, IW - 24, 40), @"", textFont, NSColor.secondaryLabelColor);
    self.savesProfileLabel.usesSingleLineMode = NO;
    self.savesProfileLabel.maximumNumberOfLines = 2;
    self.savesProfileLabel.autoresizingMask = NSViewWidthSizable;
    [c1 addSubview:self.savesProfileLabel];
    [root addSubview:card1];

    // Card 2: where backups are stored
    NSView *card2 = make_card(NSMakeRect(16, H - 204, IW, 96));
    card2.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;
    NSView *c2 = ((NSBox *)card2).contentView;
    NSTextField *title2 = make_label(NSMakeRect(12, 9, IW - 24, 18),
                                     ordr_tr(@"백업 저장 위치", @"Backup Locations", @"バックアップの保存先", @"备份存储位置"),
                                     titleFont, NSColor.labelColor);
    title2.autoresizingMask = NSViewWidthSizable;
    [c2 addSubview:title2];

    [c2 addSubview:make_label(NSMakeRect(12, 38, 108, 16),
                              ordr_tr(@"로컬 자동 백업", @"Local backup", @"ローカル", @"本地自动备份"),
                              textFont, NSColor.secondaryLabelColor)];
    self.savesLocalPath = make_label(NSMakeRect(124, 38, IW - 124 - 88, 16), @"", textFont, NSColor.labelColor);
    self.savesLocalPath.lineBreakMode = NSLineBreakByTruncatingMiddle;
    self.savesLocalPath.autoresizingMask = NSViewWidthSizable;
    [c2 addSubview:self.savesLocalPath];
    NSButton *openLocal = small_button(NSMakeRect(IW - 80, 34, 68, 24),
                                       ordr_tr(@"열기", @"Open", @"開く", @"打开"), self, @selector(openLocalBackups:));
    openLocal.autoresizingMask = NSViewMinXMargin;
    [c2 addSubview:openLocal];

    [c2 addSubview:make_label(NSMakeRect(12, 60, 108, 16),
                              ordr_tr(@"추가 백업 폴더", @"Extra folder", @"追加フォルダ", @"额外备份文件夹"),
                              textFont, NSColor.secondaryLabelColor)];
    [c2 addSubview:make_label(NSMakeRect(12, 76, 108, 14),
                              ordr_tr(@"(클라우드/외장)", @"(cloud/external)", @"(クラウド/外付け)", @"（云盘/外置）"),
                              [NSFont systemFontOfSize:10.0], NSColor.tertiaryLabelColor)];
    self.savesMirrorPath = make_label(NSMakeRect(124, 60, IW - 124 - 200, 16), @"", textFont, NSColor.labelColor);
    self.savesMirrorPath.lineBreakMode = NSLineBreakByTruncatingMiddle;
    self.savesMirrorPath.autoresizingMask = NSViewWidthSizable;
    [c2 addSubview:self.savesMirrorPath];
    self.savesMirrorBadge = make_label(NSMakeRect(124, 76, IW - 124 - 200, 14), @"",
                                       [NSFont systemFontOfSize:10.5 weight:NSFontWeightMedium], NSColor.tertiaryLabelColor);
    self.savesMirrorBadge.autoresizingMask = NSViewWidthSizable;
    [c2 addSubview:self.savesMirrorBadge];
    NSButton *choose = small_button(NSMakeRect(IW - 192, 63, 108, 24),
                                    ordr_tr(@"폴더 선택…", @"Choose…", @"フォルダ選択…", @"选择文件夹…"),
                                    self, @selector(chooseMirrorFolder:));
    choose.autoresizingMask = NSViewMinXMargin;
    [c2 addSubview:choose];
    self.savesMirrorClear = small_button(NSMakeRect(IW - 80, 63, 68, 24),
                                         ordr_tr(@"해제", @"Remove", @"解除", @"取消"), self, @selector(clearMirrorFolder:));
    self.savesMirrorClear.autoresizingMask = NSViewMinXMargin;
    [c2 addSubview:self.savesMirrorClear];
    [root addSubview:card2];

    // Backup history
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(16, 48, IW, H - 204 - 48 - 10)];
    scroll.hasVerticalScroller = YES;
    scroll.autohidesScrollers = YES;
    scroll.borderType = NSBezelBorder;
    scroll.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    NSTableView *tv = [[NSTableView alloc] initWithFrame:scroll.bounds];
    tv.usesAlternatingRowBackgroundColors = YES;
    tv.rowHeight = 22.0;
    tv.allowsMultipleSelection = NO;
    tv.columnAutoresizingStyle = NSTableViewUniformColumnAutoresizingStyle;
    NSArray<NSArray *> *cols = @[
        @[ @"date", ordr_tr(@"백업 일시", @"Backed Up", @"保存日時", @"备份时间"), @146 ],
        @[ @"account", ordr_tr(@"계정", @"Account", @"アカウント", @"账号"), @160 ],
        @[ @"kind", ordr_tr(@"구분", @"Type", @"種類", @"类型"), @88 ],
        @[ @"source", ordr_tr(@"위치", @"Location", @"場所", @"位置"), @88 ],
        @[ @"size", ordr_tr(@"파일 수 · 크기", @"Files · Size", @"ファイル数・サイズ", @"文件数 · 大小"), @120 ],
    ];
    for (NSArray *c in cols) {
        NSTableColumn *tc = [[NSTableColumn alloc] initWithIdentifier:c[0]];
        tc.title = c[1];
        tc.width = [c[2] doubleValue];
        tc.minWidth = 60.0;
        tc.editable = NO;
        tc.resizingMask = NSTableColumnAutoresizingMask | NSTableColumnUserResizingMask;
        [tv addTableColumn:tc];
    }
    OrdrSavesTableSource *source = [[OrdrSavesTableSource alloc] init];
    source.rows = @[];
    __weak OrdrMenuController *weakSelf = self;
    source.onSelection = ^{ [weakSelf syncSavesButtons]; };
    self.savesSource = source;
    tv.dataSource = source;
    tv.delegate = source;
    scroll.documentView = tv;
    self.savesTable = tv;
    [root addSubview:scroll];

    // Bottom action bar
    self.savesRestoreBtn = small_button(NSMakeRect(16, 13, 128, 24),
                                        ordr_tr(@"선택 백업 복구", @"Restore Selected", @"選択を復元", @"恢复所选备份"),
                                        self, @selector(restoreSelectedSave:));
    self.savesRestoreBtn.autoresizingMask = NSViewMaxYMargin;
    [root addSubview:self.savesRestoreBtn];
    NSButton *refresh = small_button(NSMakeRect(150, 13, 78, 24),
                                     ordr_tr(@"새로고침", @"Refresh", @"更新", @"刷新"), self, @selector(refreshSavesAction:));
    refresh.autoresizingMask = NSViewMaxYMargin;
    [root addSubview:refresh];
    self.savesFeedback = make_label(NSMakeRect(236, 17, W - 236 - 182, 17), @"", [NSFont systemFontOfSize:11.0],
                                    NSColor.secondaryLabelColor);
    self.savesFeedback.autoresizingMask = NSViewWidthSizable | NSViewMaxYMargin;
    [root addSubview:self.savesFeedback];
    NSButton *openData = small_button(NSMakeRect(W - 16 - 160, 13, 160, 24),
                                      ordr_tr(@"CustomMapData 열기", @"Open CustomMapData", @"CustomMapData を開く", @"打开 CustomMapData"),
                                      self, @selector(openCustomMapData:));
    openData.autoresizingMask = NSViewMinXMargin | NSViewMaxYMargin;
    [root addSubview:openData];

    self.savesWindow = win;
    [self applySavesSnapshot:self.savesData ?: @{}];
}

- (void)showSavesWindow:(id)sender {
    [self buildSavesWindowIfNeeded];
    [self reloadSavesWindowData];
    [self.savesWindow makeKeyAndOrderFront:nil];
    [NSApp activate];
}

- (void)reloadSavesWindowData {
    dispatch_async(saves_queue(), ^{
        NSDictionary *data = take_json(ordr_saves_snapshot_json());
        dispatch_async(dispatch_get_main_queue(), ^{ [self applySavesSnapshot:data]; });
    });
}

- (void)applySavesSnapshot:(NSDictionary *)data {
    // Snapshots arrive from two queues. An older one must not replace a newer one.
    if (json_num(data, @"revision") < json_num(self.savesData ?: @{}, @"revision")) return;
    self.savesData = data;
    if (!self.savesWindow) return;

    // Card 1
    NSMutableAttributedString *lines = [[NSMutableAttributedString alloc] init];
    NSArray<NSDictionary *> *profiles = json_rows(data, @"profiles");
    // Damaged saves first: only two lines are visible, the rest is in the tooltip.
    profiles = [profiles sortedArrayUsingComparator:^NSComparisonResult(NSDictionary *a, NSDictionary *b) {
        return [@(json_num(a, @"complete")) compare:@(json_num(b, @"complete"))];
    }];
    for (NSDictionary *p in profiles) {
        NSString *state = ordr_tr(@"정상", @"OK", @"正常", @"正常");
        NSColor *color = NSColor.systemGreenColor;
        if (json_num(p, @"settling")) {
            state = ordr_tr(@"대기 중 (저장 중)", @"Waiting (being saved)", @"待機中 (保存中)", @"等待中（正在保存）");
            color = NSColor.systemGrayColor;
        } else if (!json_num(p, @"complete")) {
            state = ordr_tr(@"⚠ 불완전·손상", @"⚠ Incomplete / damaged", @"⚠ 不完全・破損", @"⚠ 不完整·损坏");
            color = NSColor.systemOrangeColor;
        }
        id expected = p[@"expectedChunks"];
        NSString *total = [expected isKindOfClass:NSNumber.class] ? [expected stringValue] : @"?";
        NSString *info = [NSString stringWithFormat:@"%@%@  ·  %@ %lld/%@  ·  %@  ·  ", lines.length ? @"\n" : @"",
                          json_str(p, @"profileName"), ordr_tr(@"청크", @"chunks", @"チャンク", @"分块"),
                          json_num(p, @"presentChunks"), total, local_time(json_num(p, @"latestMtimeUnix"))];
        [lines appendAttributedString:[[NSAttributedString alloc] initWithString:info
                                                                      attributes:@{NSForegroundColorAttributeName: NSColor.labelColor}]];
        [lines appendAttributedString:[[NSAttributedString alloc] initWithString:state
                                                                      attributes:@{NSForegroundColorAttributeName: color}]];
    }
    if (!profiles.count) {
        NSString *none = ordr_tr(@"대기 중 · 원랜디에서 처음 세이브하면 자동으로 감지합니다.",
                                 @"Waiting · detected automatically after your first ORDR save.",
                                 @"待機中・ORDR で最初にセーブすると自動検出します。",
                                 @"等待中 · 首次在 ORDR 存档后自动检测。");
        [lines appendAttributedString:[[NSAttributedString alloc] initWithString:none
                                                                      attributes:@{NSForegroundColorAttributeName: NSColor.systemGrayColor}]];
    }
    [lines addAttribute:NSFontAttributeName value:[NSFont systemFontOfSize:11.5] range:NSMakeRange(0, lines.length)];
    self.savesProfileLabel.attributedStringValue = lines;
    self.savesProfileLabel.toolTip = lines.string;

    BOOL autoOn = data[@"autoBackup"] ? json_num(data, @"autoBackup") != 0 : YES;
    self.savesAutoCheck.state = autoOn ? NSControlStateValueOn : NSControlStateValueOff;
    self.savesAutoCheck.title = autoOn ? ordr_tr(@"자동 백업 (ON)", @"Auto-backup (ON)", @"自動バックアップ (ON)", @"自动备份 (开)")
                                       : ordr_tr(@"자동 백업 (OFF)", @"Auto-backup (OFF)", @"自動バックアップ (OFF)", @"自动备份 (关)");

    // Card 2
    NSString *local = json_str(data, @"localBackupDir");
    self.savesLocalPath.stringValue = [local stringByAbbreviatingWithTildeInPath];
    self.savesLocalPath.toolTip = local;
    NSString *mirror = json_str(data, @"mirrorDir");
    BOOL hasMirror = mirror.length > 0;
    self.savesMirrorPath.stringValue = hasMirror
        ? [mirror stringByAbbreviatingWithTildeInPath]
        : ordr_tr(@"미지정 — Google Drive · Dropbox · OneDrive 등 선택 가능",
                  @"Not set — e.g. Google Drive, Dropbox, OneDrive",
                  @"未設定 — Google Drive・Dropbox・OneDrive など",
                  @"未设置 — 可选 Google Drive、Dropbox、OneDrive 等");
    self.savesMirrorPath.textColor = hasMirror ? NSColor.labelColor : NSColor.tertiaryLabelColor;
    self.savesMirrorPath.toolTip = hasMirror ? mirror : nil;
    self.savesMirrorBadge.stringValue = hasMirror ? json_str(data, @"mirrorStatus") : @"";
    self.savesMirrorBadge.textColor = [json_str(data, @"mirrorState") isEqualToString:@"ok"] ? NSColor.systemGreenColor
                                                                                           : NSColor.systemOrangeColor;
    self.savesMirrorClear.enabled = hasMirror;

    // Table (keeps the selected backup selected)
    OrdrSavesTableSource *source = self.savesSource;
    NSString *selected = [self selectedSaveID];
    source.rows = json_rows(data, @"backups");
    [self.savesTable reloadData];
    [self selectSaveWithID:selected];
}

- (NSString *)selectedSaveID {
    return json_str([self selectedSave] ?: @{}, @"id");
}

/// Selects the backup with this ID, or nothing if it is not listed.
- (void)selectSaveWithID:(NSString *)backupID {
    NSArray<NSDictionary *> *rows = ((OrdrSavesTableSource *)self.savesSource).rows;
    NSUInteger index = [rows indexOfObjectPassingTest:^BOOL(NSDictionary *b, NSUInteger i, BOOL *stop) {
        return backupID.length && [json_str(b, @"id") isEqualToString:backupID];
    }];
    if (index == NSNotFound) {
        [self.savesTable deselectAll:nil];
    } else {
        [self.savesTable selectRowIndexes:[NSIndexSet indexSetWithIndex:index] byExtendingSelection:NO];
    }
    [self syncSavesButtons];
}

- (NSDictionary *)selectedSave {
    NSArray *rows = ((OrdrSavesTableSource *)self.savesSource).rows;
    NSInteger index = self.savesTable.selectedRow;
    return index >= 0 && (NSUInteger)index < rows.count ? rows[index] : nil;
}

- (void)syncSavesButtons {
    self.savesRestoreBtn.enabled = !self.savesRestoring && [self selectedSave] != nil;
}

/// Runs a blocking save operation off the main thread, then shows its result everywhere.
/// `done` runs on the main thread before the window is updated.
- (void)runSavesAction:(char * (^)(void))action onQueue:(dispatch_queue_t)queue completion:(void (^)(void))done {
    self.savesFeedback.stringValue = ordr_tr(@"처리 중…", @"Working…", @"処理中…", @"处理中…");
    self.savesFeedback.textColor = NSColor.secondaryLabelColor;
    dispatch_async(queue, ^{
        @autoreleasepool {
            NSDictionary *result = take_json(action());
            NSDictionary *data = take_json(ordr_saves_snapshot_json());
            dispatch_async(dispatch_get_main_queue(), ^{
                if (done) done();
                [self applySavesSnapshot:data];
                [self showSavesNote:json_str(result, @"message") warning:!json_num(result, @"ok")];
            });
        }
    });
}

/// Shows a result in the manager window and, for a few seconds, in the mini window status line.
- (void)showSavesNote:(NSString *)text warning:(BOOL)warning {
    NSColor *color = warning ? NSColor.systemOrangeColor : NSColor.systemGreenColor;
    self.savesFeedback.stringValue = text;
    self.savesFeedback.toolTip = text;
    self.savesFeedback.textColor = color;
    if (!text.length) return;
    NSUInteger token = ++self.savesNoteToken;
    self.savesNoteActive = YES;
    self.winSavesLabel.stringValue = text;
    self.winSavesLabel.toolTip = text;
    self.winSavesLabel.textColor = color;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        if (self.savesNoteToken != token) return;
        self.savesNoteActive = NO;
        [self applySavesSummary:self.savesSummary warning:self.savesSummaryWarning];
    });
}

- (void)applySavesSummary:(NSString *)line warning:(BOOL)warning {
    self.savesSummary = line;
    self.savesSummaryWarning = warning;
    if (!line.length) return;
    self.savesLine.title = line;
    if (self.savesNoteActive) return;
    self.winSavesLabel.stringValue = line;
    self.winSavesLabel.toolTip = line;
    self.winSavesLabel.textColor = warning ? NSColor.systemOrangeColor : NSColor.labelColor;
}

// MARK: - Actions

- (void)backupSavesNow:(id)sender {
    [self runSavesAction:^{ return ordr_saves_backup_now(); } onQueue:saves_queue() completion:nil];
}

- (void)refreshSavesAction:(id)sender {
    self.savesFeedback.stringValue = ordr_tr(@"새로고침 중…", @"Refreshing…", @"更新中…", @"正在刷新…");
    self.savesFeedback.textColor = NSColor.secondaryLabelColor;
    dispatch_async(saves_queue(), ^{
        NSDictionary *data = take_json(ordr_saves_refresh_json());
        dispatch_async(dispatch_get_main_queue(), ^{
            [self applySavesSnapshot:data];
            self.savesFeedback.stringValue = ordr_tr(@"목록을 새로고침했습니다.", @"List refreshed.", @"一覧を更新しました。", @"列表已刷新。");
            self.savesFeedback.textColor = NSColor.secondaryLabelColor;
        });
    });
}

- (void)toggleSavesAutoBackup:(id)sender {
    int32_t enabled = self.savesAutoCheck.state == NSControlStateValueOn;
    dispatch_async(saves_queue(), ^{
        BOOL stored = ordr_saves_set_auto_backup(enabled) != 0;
        // The checkbox always ends up showing what was really stored.
        NSDictionary *data = take_json(ordr_saves_snapshot_json());
        dispatch_async(dispatch_get_main_queue(), ^{
            [self applySavesSnapshot:data];
            if (stored) return;
            [self showSavesNote:ordr_tr(@"⚠ 자동 백업 설정을 저장하지 못했습니다.",
                                        @"⚠ Could not store the auto-backup setting.",
                                        @"⚠ 自動バックアップの設定を保存できませんでした。",
                                        @"⚠ 无法保存自动备份设置。")
                        warning:YES];
        });
    });
}

- (void)chooseMirrorFolder:(id)sender {
    NSOpenPanel *panel = [NSOpenPanel openPanel];
    panel.canChooseFiles = NO;
    panel.canChooseDirectories = YES;
    panel.canCreateDirectories = YES;
    panel.allowsMultipleSelection = NO;
    panel.prompt = ordr_tr(@"선택", @"Choose", @"選択", @"选择");
    panel.message = ordr_tr(@"세이브를 추가로 보관할 폴더를 선택하세요 (Google Drive · Dropbox · OneDrive · 외장 디스크 등).",
                            @"Choose a folder for extra save backups (Google Drive, Dropbox, OneDrive, external disk…).",
                            @"追加の保存先フォルダを選択してください (Google Drive・Dropbox・OneDrive・外付けなど)。",
                            @"选择用于额外备份存档的文件夹（Google Drive、Dropbox、OneDrive、外置磁盘等）。");
    [panel beginSheetModalForWindow:self.savesWindow completionHandler:^(NSModalResponse response) {
        NSString *path = panel.URL.path;
        if (response != NSModalResponseOK || !path.length) return;
        [self runSavesAction:^{ return ordr_saves_set_mirror_dir(path.fileSystemRepresentation); }
                     onQueue:saves_mirror_queue()
                  completion:nil];
    }];
}

- (void)clearMirrorFolder:(id)sender {
    [self runSavesAction:^{ return ordr_saves_set_mirror_dir(NULL); } onQueue:saves_queue() completion:nil];
}

/// Asks before a restore. Names the exact folder that will be replaced.
- (NSAlert *)restoreAlertForSave:(NSDictionary *)backup {
    NSAlert *alert = [[NSAlert alloc] init];
    alert.messageText = [NSString stringWithFormat:@"%@ · %@", json_str(backup, @"profileName"),
                         local_time(json_num(backup, @"backedUpUnix"))];
    NSString *info = ordr_tr(@"선택한 시점으로 원랜디 세이브를 복구할까요? 현재 세이브는 덮어쓰기 전에 자동으로 안전 백업됩니다.",
                             @"Restore your ORDR save to this point? The current save is backed up automatically before it is replaced.",
                             @"この時点の ORDR セーブに復元しますか？現在のセーブは上書き前に自動でバックアップされます。",
                             @"要将 ORDR 存档恢复到所选时间点吗？当前存档会在覆盖前自动安全备份。");
    info = [info stringByAppendingFormat:@"\n\n%@: %@", ordr_tr(@"대상 폴더", @"Target folder", @"対象フォルダ", @"目标文件夹"),
            json_str(backup, @"relDir")];
    if (!json_num(backup, @"complete")) {
        alert.alertStyle = NSAlertStyleCritical;
        info = [info stringByAppendingFormat:@"\n\n%@",
                ordr_tr(@"⚠ 주의: 이 항목은 불완전(손상) 상태로 보관된 복구 전 사본입니다. 복구 시 현재 세이브는 먼저 안전 백업됩니다.",
                        @"⚠ Warning: this is a pre-restore copy that was kept in an incomplete (damaged) state. The current save is backed up first.",
                        @"⚠ 注意: この項目は不完全 (破損) な状態で保管された復元前のコピーです。復元時は現在のセーブを先にバックアップします。",
                        @"⚠ 注意：此项是以不完整（损坏）状态保留的恢复前副本。恢复时会先安全备份当前存档。")];
    }
    alert.informativeText = info;
    [alert addButtonWithTitle:ordr_tr(@"복구", @"Restore", @"復元", @"恢复")];
    [alert addButtonWithTitle:ordr_tr(@"취소", @"Cancel", @"キャンセル", @"取消")];
    return alert;
}

- (void)restoreSelectedSave:(id)sender {
    NSDictionary *backup = [self selectedSave];
    NSString *backupID = json_str(backup ?: @{}, @"id");
    if (!backupID.length || self.savesRestoring) return;
    [[self restoreAlertForSave:backup] beginSheetModalForWindow:self.savesWindow completionHandler:^(NSModalResponse response) {
        if (response != NSAlertFirstButtonReturn) return;
        // Only this restore's own completion may enable the button again.
        NSUInteger token = ++self.savesRestoreToken;
        self.savesRestoring = YES;
        [self syncSavesButtons];
        [self runSavesAction:^{ return ordr_saves_restore(backupID.UTF8String); }
                     onQueue:saves_mirror_queue()
                  completion:^{
            if (self.savesRestoreToken == token) self.savesRestoring = NO;
        }];
    }];
}

/// Opens the deepest existing folder, so this also works before the first save.
- (void)openNearestFolder:(NSString *)path {
    while (path.length > 1 && ![NSFileManager.defaultManager fileExistsAtPath:path]) {
        path = path.stringByDeletingLastPathComponent;
    }
    if (path.length > 1) [NSWorkspace.sharedWorkspace openURL:[NSURL fileURLWithPath:path isDirectory:YES]];
}

/// `key` of the current data or, while nothing has loaded yet, the default location.
- (void)openSavesFolder:(NSString *)key fallback:(NSString *)relPath {
    NSString *path = json_str(self.savesData ?: @{}, key);
    if (!path.length) {
        path = [[NSHomeDirectory() stringByAppendingPathComponent:@"Library/Application Support"]
                stringByAppendingPathComponent:relPath];
    }
    [self openNearestFolder:path];
}

- (void)openLocalBackups:(id)sender {
    [self openSavesFolder:@"localBackupDir" fallback:@"ordr_helper_mac/save_backups"];
}

- (void)openCustomMapData:(id)sender {
    [self openSavesFolder:@"customMapDataDir" fallback:@"Blizzard/Warcraft III/CustomMapData"];
}

@end

// MARK: - C FFI Entrypoints

void menubar_notify_saves_changed(void) {
    @autoreleasepool {
        dispatch_async(dispatch_get_main_queue(), ^{
            if (g_controller.savesWindow.visible) [g_controller reloadSavesWindowData];
        });
    }
}

void menubar_update_saves_summary(const char *line, int32_t has_warning) {
    @autoreleasepool {
        NSString *text = line ? [NSString stringWithUTF8String:line] : @"";
        dispatch_async(dispatch_get_main_queue(), ^{
            [g_controller applySavesSummary:text warning:has_warning != 0];
        });
    }
}
