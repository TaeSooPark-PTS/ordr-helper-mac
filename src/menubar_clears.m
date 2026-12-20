#import "menubar_internal.h"

static NSString *format_duration_ko(NSInteger secs) {
    if (secs <= 0) return @"-";
    NSInteger m = secs / 60;
    NSInteger s = secs % 60;
    return [NSString stringWithFormat:@"%ld분 %02ld초", (long)m, (long)s];
}

static NSString *format_duration_short(NSInteger secs) {
    if (secs <= 0) return @"-";
    NSInteger m = secs / 60;
    NSInteger s = secs % 60;
    return [NSString stringWithFormat:@"%ld:%02ld", (long)m, (long)s];
}

@implementation OrdrMenuController (Clears)

// MARK: - Native Clear History & Stats Viewer Window

- (void)buildClearsWindowIfNeeded {
    if (self.clearsWindow) return;

    NSRect frame = NSMakeRect(0, 0, 640, 420);
    NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable;
    NSWindow *win = [[NSWindow alloc] initWithContentRect:frame
                                                styleMask:style
                                                  backing:NSBackingStoreBuffered
                                                    defer:NO];
    win.title = @"ordr_helper_mac · 클리어 기록 & 통계";
    win.minSize = NSMakeSize(540, 340);
    win.releasedWhenClosed = NO;
    win.delegate = self;
    [win center];

    NSView *root = win.contentView;
    CGFloat W = frame.size.width;
    CGFloat H = frame.size.height;

    // Top 3 Stat Cards
    NSView *statsStrip = [[NSView alloc] initWithFrame:NSMakeRect(16, H - 72, W - 32, 58)];
    statsStrip.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;

    CGFloat cardW = floor((W - 32 - 20) / 3.0);
    NSArray<NSString *> *titles = @[ @"총 클리어", @"최단 클리어 타임", @"평균 클리어 타임" ];
    NSMutableArray<NSTextField *> *valFields = [NSMutableArray array];
    for (NSUInteger i = 0; i < 3; i++) {
        NSView *card = make_card(NSMakeRect((CGFloat)i * (cardW + 10.0), 0, cardW, 56));
        NSView *inner = ((NSBox *)card).contentView;
        NSTextField *t = make_label(NSMakeRect(12, 8, cardW - 24, 15),
                                    titles[i],
                                    [NSFont systemFontOfSize:11.0 weight:NSFontWeightMedium],
                                    [NSColor secondaryLabelColor]);
        NSTextField *v = make_label(NSMakeRect(12, 26, cardW - 24, 22),
                                    @"-",
                                    [NSFont systemFontOfSize:16.0 weight:NSFontWeightBold],
                                    [NSColor labelColor]);
        [inner addSubview:t];
        [inner addSubview:v];
        [statsStrip addSubview:card];
        [valFields addObject:v];
    }
    self.statTotalVal = valFields[0];
    self.statFastestVal = valFields[1];
    self.statAvgVal = valFields[2];
    [root addSubview:statsStrip];

    // TableView inside NSScrollView
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(16, 48, W - 32, H - 130)];
    scroll.hasVerticalScroller = YES;
    scroll.hasHorizontalScroller = NO;
    scroll.borderType = NSBezelBorder;
    scroll.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;

    NSTableView *tv = [[NSTableView alloc] initWithFrame:scroll.bounds];
    tv.usesAlternatingRowBackgroundColors = YES;
    tv.rowHeight = 22.0;
    tv.allowsMultipleSelection = NO;
    tv.dataSource = self;
    tv.delegate = self;

    NSArray<NSDictionary *> *cols = @[
        @{ @"id": @"date", @"title": @"일시", @"w": @100 },
        @{ @"id": @"trigger", @"title": @"감지", @"w": @74 },
        @{ @"id": @"dur", @"title": @"시간", @"w": @58 },
        @{ @"id": @"units", @"title": @"유닛", @"w": @52 },
        @{ @"id": @"special", @"title": @"오로성 · 기록지침", @"w": @142 },
        @{ @"id": @"save", @"title": @"세이브 코드", @"w": @170 },
    ];
    for (NSDictionary *c in cols) {
        NSTableColumn *tc = [[NSTableColumn alloc] initWithIdentifier:c[@"id"]];
        tc.title = c[@"title"];
        tc.width = [c[@"w"] doubleValue];
        tc.minWidth = 44.0;
        tc.editable = NO;
        [tv addTableColumn:tc];
    }
    scroll.documentView = tv;
    self.clearsTable = tv;
    [root addSubview:scroll];

    // Bottom Action Bar
    NSView *bottomBar = [[NSView alloc] initWithFrame:NSMakeRect(16, 12, W - 32, 26)];
    bottomBar.autoresizingMask = NSViewWidthSizable | NSViewMaxYMargin;

    NSButton *copyBtn = make_button(NSMakeRect(0, 1, 146, 24),
                                    @"선택 세이브코드 복사",
                                    self,
                                    @selector(copySelectedClear:));
    copyBtn.controlSize = NSControlSizeSmall;
    [bottomBar addSubview:copyBtn];

    NSButton *refreshBtn = make_button(NSMakeRect(154, 1, 74, 24),
                                       @"새로고침",
                                       self,
                                       @selector(refreshClearsAction:));
    refreshBtn.controlSize = NSControlSizeSmall;
    [bottomBar addSubview:refreshBtn];

    self.clearsFeedbackLabel = make_label(NSMakeRect(236, 4, W - 32 - 366, 17),
                                          @"",
                                          [NSFont systemFontOfSize:11.0],
                                          [NSColor secondaryLabelColor]);
    self.clearsFeedbackLabel.autoresizingMask = NSViewWidthSizable;
    [bottomBar addSubview:self.clearsFeedbackLabel];

    NSButton *openJsonBtn = make_button(NSMakeRect(W - 32 - 122, 1, 122, 24),
                                        @"JSON 파일 열기",
                                        self,
                                        @selector(openClearsLog:));
    openJsonBtn.controlSize = NSControlSizeSmall;
    openJsonBtn.autoresizingMask = NSViewMinXMargin;
    [bottomBar addSubview:openJsonBtn];

    [root addSubview:bottomBar];
    self.clearsWindow = win;
}

- (void)showClearsWindow:(id)sender {
    [self buildClearsWindowIfNeeded];
    [self reloadClearsWindowData];
    [self.clearsWindow makeKeyAndOrderFront:nil];
    [NSApp activate];
}

- (void)refreshClearsAction:(id)sender {
    [self reloadClearsWindowData];
    self.clearsFeedbackLabel.stringValue = @"목록을 새로고침했습니다.";
}

static NSArray *load_clear_records_file(NSString *relPath) {
    NSString *file = [NSHomeDirectory() stringByAppendingPathComponent:relPath];
    NSData *data = [NSData dataWithContentsOfFile:file];
    if (!data || data.length == 0) return @[];
    id obj = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    return [obj isKindOfClass:[NSArray class]] ? (NSArray *)obj : @[];
}

static BOOL record_duration_partial(NSDictionary *d) {
    id v = d[@"duration_partial"];
    return [v isKindOfClass:[NSNumber class]] && [(NSNumber *)v boolValue];
}

- (void)reloadClearsWindowData {
    // Newest first: active records (clears.json), then older ones moved to clears_archive.json.
    NSMutableArray *ordered = [NSMutableArray array];
    for (id item in [load_clear_records_file(kClearsRelPath) reverseObjectEnumerator]) {
        [ordered addObject:item];
    }
    for (id item in [load_clear_records_file(kClearsArchiveRelPath) reverseObjectEnumerator]) {
        [ordered addObject:item];
    }

    NSMutableArray<NSDictionary *> *rows = [NSMutableArray array];
    NSInteger fastest = NSIntegerMax;
    NSInteger durSum = 0;
    NSInteger durCnt = 0;

    for (id item in ordered) {
        if (![item isKindOfClass:[NSDictionary class]]) continue;
        NSDictionary *d = (NSDictionary *)item;
        [rows addObject:d];
        NSInteger dur = [d[@"duration_sec"] integerValue];
        // Partial durations (app attached mid-game) would distort fastest/average stats.
        if (dur > 0 && !record_duration_partial(d)) {
            if (dur < fastest) fastest = dur;
            durSum += dur;
            durCnt += 1;
        }
    }

    self.clearRows = rows;
    if (self.statTotalVal) {
        self.statTotalVal.stringValue = [NSString stringWithFormat:@"%lu회", (unsigned long)rows.count];
        self.statFastestVal.stringValue = (durCnt > 0) ? format_duration_ko(fastest) : @"-";
        self.statAvgVal.stringValue = (durCnt > 0) ? format_duration_ko(durSum / durCnt) : @"-";
    }
    if (self.clearsTable) {
        [self.clearsTable reloadData];
    }
}

- (void)copySelectedClear:(id)sender {
    NSInteger row = self.clearsTable ? self.clearsTable.selectedRow : -1;
    if (row < 0 && self.clearRows.count > 0) {
        row = 0;
    }
    if (row < 0 || (NSUInteger)row >= self.clearRows.count) {
        self.clearsFeedbackLabel.stringValue = @"복사할 클리어 기록이 없습니다.";
        return;
    }
    NSDictionary *d = self.clearRows[(NSUInteger)row];
    id snipObj = d[@"save_snippet"];
    NSString *toCopy = nil;
    if ([snipObj isKindOfClass:[NSString class]] && [(NSString *)snipObj length] > 0) {
        toCopy = (NSString *)snipObj;
    } else {
        NSString *iso = [d[@"cleared_at_iso"] isKindOfClass:[NSString class]] ? d[@"cleared_at_iso"] : @"";
        NSInteger units = [d[@"owned_unit_total"] integerValue];
        NSInteger dur = [d[@"duration_sec"] integerValue];
        toCopy = [NSString stringWithFormat:@"ORDR 클리어 (%@ · %@ · %ld기)", iso, format_duration_ko(dur), (long)units];
    }
    NSPasteboard *pb = [NSPasteboard generalPasteboard];
    [pb clearContents];
    [pb setString:toCopy forType:NSPasteboardTypeString];
    self.clearsFeedbackLabel.stringValue = [NSString stringWithFormat:@"✓ 복사됨: %@", toCopy];
}

- (NSInteger)numberOfRowsInTableView:(NSTableView *)tableView {
    return (NSInteger)self.clearRows.count;
}

- (NSView *)tableView:(NSTableView *)tableView viewForTableColumn:(NSTableColumn *)tableColumn row:(NSInteger)row {
    if (row < 0 || (NSUInteger)row >= self.clearRows.count) return nil;
    NSDictionary *d = self.clearRows[(NSUInteger)row];
    NSString *cid = tableColumn.identifier;
    NSString *text = @"-";

    if ([cid isEqualToString:@"date"]) {
        double ts = [d[@"cleared_at_unix"] doubleValue];
        if (ts > 0) {
            NSDateFormatter *df = [[NSDateFormatter alloc] init];
            df.dateFormat = @"MM-dd HH:mm";
            text = [df stringFromDate:[NSDate dateWithTimeIntervalSince1970:ts]];
        } else if ([d[@"cleared_at_iso"] isKindOfClass:[NSString class]]) {
            text = d[@"cleared_at_iso"];
        }
    } else if ([cid isEqualToString:@"trigger"]) {
        NSString *tr = [d[@"trigger"] isKindOfClass:[NSString class]] ? d[@"trigger"] : @"";
        if ([tr isEqualToString:@"memory_victory"]) text = @"승리감지";
        else if ([tr isEqualToString:@"custom_map_data"]) text = @"세이브감지";
        else if ([tr isEqualToString:@"memory_victory+custom_map_data"]) text = @"승리+세이브";
        else text = @"수동저장";
    } else if ([cid isEqualToString:@"dur"]) {
        NSInteger dur = [d[@"duration_sec"] integerValue];
        text = format_duration_short(dur);
        if (dur > 0 && record_duration_partial(d)) {
            // App attached mid-game: real play time was at least this long.
            text = [@"≥" stringByAppendingString:text];
        }
    } else if ([cid isEqualToString:@"units"]) {
        text = [NSString stringWithFormat:@"%ld기", (long)[d[@"owned_unit_total"] integerValue]];
    } else if ([cid isEqualToString:@"special"]) {
        NSMutableArray<NSString *> *parts = [NSMutableArray array];
        NSArray *g = [d[@"gorosei"] isKindOfClass:[NSArray class]] ? d[@"gorosei"] : @[];
        NSArray *rec = [d[@"record_items"] isKindOfClass:[NSArray class]] ? d[@"record_items"] : @[];
        if (g.count > 0) [parts addObject:[g componentsJoinedByString:@"·"]];
        if (rec.count > 0) [parts addObject:[NSString stringWithFormat:@"기록 %lu", (unsigned long)rec.count]];
        text = parts.count > 0 ? [parts componentsJoinedByString:@" / "] : @"-";
    } else if ([cid isEqualToString:@"save"]) {
        id sn = d[@"save_snippet"];
        if ([sn isKindOfClass:[NSString class]] && [(NSString *)sn length] > 0) {
            text = (NSString *)sn;
        }
    }

    NSTextField *cell = [tableView makeViewWithIdentifier:cid owner:self];
    if (!cell) {
        cell = make_label(NSMakeRect(0, 0, tableColumn.width, 20),
                          text,
                          [NSFont systemFontOfSize:11.5],
                          [NSColor labelColor]);
        cell.identifier = cid;
    } else {
        cell.stringValue = text;
    }
    return cell;
}

- (void)openClearsLog:(id)sender {
    NSFileManager *fm = [NSFileManager defaultManager];
    NSString *dir = [NSHomeDirectory() stringByAppendingPathComponent:kAppSupportRelDir];
    NSString *file = [NSHomeDirectory() stringByAppendingPathComponent:kClearsRelPath];
    [fm createDirectoryAtPath:dir withIntermediateDirectories:YES attributes:nil error:nil];
    if (![fm fileExistsAtPath:file]) {
        [@"[]\n" writeToFile:file atomically:YES encoding:NSUTF8StringEncoding error:nil];
    }
    [[NSWorkspace sharedWorkspace] activateFileViewerSelectingURLs:@[ [NSURL fileURLWithPath:file] ]];
}

@end
