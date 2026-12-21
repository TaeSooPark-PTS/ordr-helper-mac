#import "menubar_internal.h"
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

static NSString *format_duration_localized(NSInteger secs) {
    if (secs <= 0) return @"-";
    NSInteger m = secs / 60;
    NSInteger s = secs % 60;
    switch (ordr_current_lang()) {
        case ORDRLangKo: return [NSString stringWithFormat:@"%ld분 %02ld초", (long)m, (long)s];
        case ORDRLangEn: return [NSString stringWithFormat:@"%ldm %02lds", (long)m, (long)s];
        case ORDRLangJa: return [NSString stringWithFormat:@"%ld分 %02ld秒", (long)m, (long)s];
        case ORDRLangZh: return [NSString stringWithFormat:@"%ld分 %02ld秒", (long)m, (long)s];
    }
    return [NSString stringWithFormat:@"%ldm %02lds", (long)m, (long)s];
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

    NSRect frame = NSMakeRect(0, 0, 800, 570);
    NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable;
    NSWindow *win = [[NSWindow alloc] initWithContentRect:frame
                                                styleMask:style
                                                  backing:NSBackingStoreBuffered
                                                    defer:NO];
    win.title = ordr_tr(@"ordr_helper_mac · 클리어 기록 & 통계",
                        @"ordr_helper_mac · Clear History & Stats",
                        @"ordr_helper_mac · クリア履歴 & 統計",
                        @"ordr_helper_mac · 通关记录与统计");
    win.contentMinSize = NSMakeSize(700, 440);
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
    NSArray<NSString *> *titles = @[
        ordr_tr(@"클리어 수", @"Clears", @"クリア数", @"通关次数"),
        ordr_tr(@"최단 클리어 타임", @"Fastest Clear", @"最短タイム", @"最快用时"),
        ordr_tr(@"평균 클리어 타임", @"Average Clear", @"平均タイム", @"平均用时"),
    ];
    NSMutableArray<NSTextField *> *valFields = [NSMutableArray array];
    for (NSUInteger i = 0; i < 3; i++) {
        NSView *card = make_card(NSMakeRect((CGFloat)i * (cardW + 10.0), 0, cardW, 56));
        card.autoresizingMask = NSViewWidthSizable;
        if (i > 0) card.autoresizingMask |= NSViewMinXMargin;
        if (i < 2) card.autoresizingMask |= NSViewMaxXMargin;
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

    NSView *filters = [[NSView alloc] initWithFrame:NSMakeRect(16, H - 110, W - 32, 28)];
    filters.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;
    self.clearSearch = [[NSSearchField alloc] initWithFrame:NSMakeRect(0, 2, W - 408, 24)];
    self.clearSearch.placeholderString = ordr_tr(@"유닛 코드, 기록지침, 변질 밴, 날짜 검색",
                                                 @"Search unit, record, ban, or date",
                                                 @"ユニット・記録・BAN・日付を検索",
                                                 @"搜索单位、记录、禁用或日期");
    self.clearSearch.autoresizingMask = NSViewWidthSizable;
    self.clearSearch.target = self;
    self.clearSearch.action = @selector(filterClears:);
    [filters addSubview:self.clearSearch];

    self.clearPeriod = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(W - 398, 0, 112, 27) pullsDown:NO];
    [self.clearPeriod addItemsWithTitles:@[
        ordr_tr(@"전체 기간", @"All Time", @"全期間", @"全部时间"),
        ordr_tr(@"오늘", @"Today", @"今日", @"今天"),
        ordr_tr(@"최근 7일", @"Last 7 Days", @"直近7日", @"近7天"),
        ordr_tr(@"최근 30일", @"Last 30 Days", @"直近30日", @"近30天"),
    ]];
    self.clearPeriod.autoresizingMask = NSViewMinXMargin;
    self.clearPeriod.target = self;
    self.clearPeriod.action = @selector(filterClears:);
    [filters addSubview:self.clearPeriod];

    self.clearSaveOnly = [NSButton checkboxWithTitle:ordr_tr(@"세이브 코드 있음", @"Has Save Code", @"セーブコードあり", @"含存档码")
                                              target:self
                                              action:@selector(filterClears:)];
    self.clearSaveOnly.frame = NSMakeRect(W - 276, 2, 136, 24);
    self.clearSaveOnly.autoresizingMask = NSViewMinXMargin;
    [filters addSubview:self.clearSaveOnly];
    self.clearCount = make_label(NSMakeRect(W - 140, 5, 108, 18), @"", [NSFont systemFontOfSize:12],
                                 NSColor.secondaryLabelColor);
    self.clearCount.alignment = NSTextAlignmentRight;
    self.clearCount.autoresizingMask = NSViewMinXMargin;
    [filters addSubview:self.clearCount];
    [root addSubview:filters];

    // TableView inside NSScrollView
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(16, 176, W - 32, H - 294)];
    scroll.hasVerticalScroller = YES;
    scroll.hasHorizontalScroller = YES;
    scroll.autohidesScrollers = YES;
    scroll.borderType = NSBezelBorder;
    scroll.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;

    NSTableView *tv = [[NSTableView alloc] initWithFrame:scroll.bounds];
    tv.usesAlternatingRowBackgroundColors = YES;
    tv.rowHeight = 22.0;
    tv.allowsMultipleSelection = NO;
    tv.dataSource = self;
    tv.delegate = self;

    NSArray<NSDictionary *> *cols = @[
        @{ @"id": @"date", @"title": ordr_tr(@"일시", @"Date", @"日時", @"日期"), @"w": @134 },
        @{ @"id": @"trigger", @"title": ordr_tr(@"감지", @"Trigger", @"検知", @"方式"), @"w": @74 },
        @{ @"id": @"dur", @"title": ordr_tr(@"시간", @"Time", @"時間", @"用时"), @"w": @58 },
        @{ @"id": @"units", @"title": ordr_tr(@"유닛", @"Units", @"ユニット", @"单位"), @"w": @52 },
        @{ @"id": @"special", @"title": ordr_tr(@"오로성 · 기록지침", @"Elders · Records", @"五老星・記録", @"五老星·记录"), @"w": @142 },
        @{ @"id": @"save", @"title": ordr_tr(@"세이브 코드", @"Save Code", @"セーブコード", @"存档码"), @"w": @170 },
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

    NSScrollView *details = [NSTextView scrollableTextView];
    details.frame = NSMakeRect(16, 48, W - 32, 118);
    details.autoresizingMask = NSViewWidthSizable | NSViewMaxYMargin;
    details.borderType = NSBezelBorder;
    details.autohidesScrollers = YES;
    self.clearDetails = (NSTextView *)details.documentView;
    self.clearDetails.editable = NO;
    self.clearDetails.textContainerInset = NSMakeSize(8, 7);
    self.clearDetails.font = [NSFont systemFontOfSize:12];
    [root addSubview:details];

    // Bottom Action Bar
    NSView *bottomBar = [[NSView alloc] initWithFrame:NSMakeRect(16, 12, W - 32, 26)];
    bottomBar.autoresizingMask = NSViewWidthSizable | NSViewMaxYMargin;

    NSButton *copyBtn = make_button(NSMakeRect(0, 1, 146, 24),
                                    ordr_tr(@"선택 세이브코드 복사", @"Copy Save Code", @"セーブコードコピー", @"复制存档码"),
                                    self,
                                    @selector(copySelectedClear:));
    copyBtn.controlSize = NSControlSizeSmall;
    [bottomBar addSubview:copyBtn];

    NSButton *refreshBtn = make_button(NSMakeRect(154, 1, 74, 24),
                                       ordr_tr(@"새로고침", @"Refresh", @"更新", @"刷新"),
                                       self,
                                       @selector(refreshClearsAction:));
    refreshBtn.controlSize = NSControlSizeSmall;
    [bottomBar addSubview:refreshBtn];

    self.clearsFeedbackLabel = make_label(NSMakeRect(236, 4, W - 32 - 492, 17),
                                          @"",
                                          [NSFont systemFontOfSize:11.0],
                                          [NSColor secondaryLabelColor]);
    self.clearsFeedbackLabel.autoresizingMask = NSViewWidthSizable;
    [bottomBar addSubview:self.clearsFeedbackLabel];

    self.clearExport = make_button(NSMakeRect(W - 32 - 248, 1, 120, 24),
                                   ordr_tr(@"CSV 내보내기…", @"Export CSV…", @"CSV書き出し…", @"导出 CSV…"), self, @selector(exportClears:));
    self.clearExport.controlSize = NSControlSizeSmall;
    self.clearExport.autoresizingMask = NSViewMinXMargin;
    self.clearExport.toolTip = ordr_tr(@"현재 목록을 세이브 코드와 파일 경로 없이 저장합니다.",
                                       @"Exports the filtered rows without save codes or file paths.",
                                       @"セーブコードやパスを除いて一覧を書き出します。",
                                       @"导出当前筛选结果（不含存档码与文件路径）。");
    [bottomBar addSubview:self.clearExport];

    NSButton *openJsonBtn = make_button(NSMakeRect(W - 32 - 122, 1, 122, 24),
                                        ordr_tr(@"기록 파일 열기", @"Open Log File", @"記録ファイルを開く", @"打开记录文件"),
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
    if (!self.historyIncomplete) {
        self.clearsFeedbackLabel.stringValue = ordr_tr(@"목록을 새로고침했습니다.", @"List refreshed.", @"一覧を更新しました。", @"列表已刷新。");
    }
}

- (void)reloadClearsWindowData {
    BOOL incomplete = NO;
    NSString *home = NSHomeDirectory();
    self.allClears = read_clear_history(@[[home stringByAppendingPathComponent:kClearsRelPath],
                                          [home stringByAppendingPathComponent:kClearsArchiveRelPath]], &incomplete);
    self.historyIncomplete = incomplete;
    [self filterClears:nil];
}

- (ORDRClear *)selectedClear {
    NSInteger index = self.clearsTable.selectedRow;
    return index >= 0 && (NSUInteger)index < self.clearRows.count ? self.clearRows[index] : nil;
}

- (void)filterClears:(id)sender {
    NSString *selection = self.selectedClear.sessionID;
    NSString *query = [self.clearSearch.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    BOOL saveOnly = self.clearSaveOnly.state == NSControlStateValueOn;
    NSInteger days = [@[@0, @1, @7, @30][self.clearPeriod.indexOfSelectedItem] integerValue];
    NSDate *start = nil;
    if (days) {
        NSCalendar *calendar = NSCalendar.currentCalendar;
        NSDate *today = [calendar startOfDayForDate:NSDate.date];
        start = [calendar dateByAddingUnit:NSCalendarUnitDay value:1 - days toDate:today options:0];
    }

    NSMutableArray *rows = [NSMutableArray array];
    NSUInteger selected = 0;
    NSInteger fastest = NSIntegerMax;
    double sum = 0;
    NSUInteger timed = 0;
    for (ORDRClear *row in self.allClears) {
        if (![row matchesQuery:query since:start withSaveOnly:saveOnly]) continue;
        if (selection.length && [row.sessionID isEqualToString:selection]) selected = rows.count;
        [rows addObject:row];
        if (row.seconds > 0 && !row.partial) {
            fastest = MIN(fastest, row.seconds);
            sum += row.seconds;
            timed++;
        }
    }

    [self.clearsTable deselectAll:nil];
    self.clearRows = rows;
    self.statTotalVal.stringValue = [NSString stringWithFormat:@"%lu%@",
        (unsigned long)rows.count,
        ordr_tr(@"회", @"", @"回", @"次")];
    self.statFastestVal.stringValue = timed ? format_duration_localized(fastest) : @"-";
    self.statAvgVal.stringValue = timed ? format_duration_localized(sum / timed) : @"-";
    self.clearCount.stringValue = [NSString stringWithFormat:@"%lu / %lu%@",
        (unsigned long)rows.count,
        (unsigned long)self.allClears.count,
        ordr_tr(@"건", @"", @"件", @"条")];
    self.clearExport.enabled = rows.count > 0;
    self.clearsFeedbackLabel.stringValue = self.historyIncomplete ? @"일부 기록을 읽지 못했습니다." : @"";
    [self.clearsTable reloadData];
    if (rows.count) {
        [self.clearsTable selectRowIndexes:[NSIndexSet indexSetWithIndex:selected] byExtendingSelection:NO];
        [self.clearsTable scrollRowToVisible:selected];
    } else {
        self.clearDetails.string = self.allClears.count ? @"조건에 맞는 기록이 없습니다." : @"아직 클리어 기록이 없습니다.";
    }
}

- (void)tableViewSelectionDidChange:(NSNotification *)notification {
    self.clearDetails.string = self.selectedClear.details ?: @"기록을 선택하면 조합을 볼 수 있습니다.";
    [self.clearDetails scrollRangeToVisible:NSMakeRange(0, 0)];
}

- (void)exportClears:(id)sender {
    NSArray *rows = self.clearRows; // Freeze the selection while the save sheet is open.
    if (!rows.count) return;
    NSSavePanel *panel = [NSSavePanel savePanel];
    panel.allowedContentTypes = @[UTTypeCommaSeparatedText];
    panel.nameFieldStringValue = @"ordr-clears.csv";
    panel.message = [NSString stringWithFormat:@"표시된 %lu건을 저장합니다. 세이브 코드와 파일 경로는 제외합니다.",
                     (unsigned long)rows.count];
    [panel beginSheetModalForWindow:self.clearsWindow completionHandler:^(NSModalResponse response) {
        if (response != NSModalResponseOK) return;
        NSError *error = nil;
        if (![clear_history_csv(rows) writeToURL:panel.URL atomically:YES encoding:NSUTF8StringEncoding error:&error]) {
            [NSApp presentError:error];
            return;
        }
        self.clearsFeedbackLabel.stringValue = [NSString stringWithFormat:@"CSV %lu%@",
            (unsigned long)rows.count,
            ordr_tr(@"건 저장 완료", @" rows exported", @"件を保存しました", @"条已导出")];
    }];
}

- (void)copySelectedClear:(id)sender {
    ORDRClear *row = self.selectedClear ?: self.clearRows.firstObject;
    if (!row) {
        self.clearsFeedbackLabel.stringValue = ordr_tr(@"복사할 클리어 기록이 없습니다.", @"No clear record to copy.", @"コピーする履歴がありません。", @"没有可复制的记录。");
        return;
    }
    NSString *text = row.snippet.length ? row.snippet :
        [NSString stringWithFormat:@"ORDR Clear (%@ · %@%@ · %ld)", row.dateText,
         row.partial && row.seconds ? @"≥" : @"", format_duration_localized(row.seconds), (long)row.unitCount];
    NSPasteboard *pb = [NSPasteboard generalPasteboard];
    [pb clearContents];
    [pb setString:text forType:NSPasteboardTypeString];
    self.clearsFeedbackLabel.stringValue = row.snippet.length
        ? ordr_tr(@"세이브 코드를 복사했습니다.", @"Save code copied.", @"セーブコードをコピーしました。", @"已复制存档码。")
        : ordr_tr(@"클리어 요약을 복사했습니다.", @"Clear summary copied.", @"クリア概要をコピーしました。", @"已复制通关摘要。");
}

- (NSInteger)numberOfRowsInTableView:(NSTableView *)tableView {
    return (NSInteger)self.clearRows.count;
}

- (NSView *)tableView:(NSTableView *)tableView viewForTableColumn:(NSTableColumn *)tableColumn row:(NSInteger)row {
    if (row < 0 || (NSUInteger)row >= self.clearRows.count) return nil;
    ORDRClear *record = self.clearRows[row];
    NSString *cid = tableColumn.identifier;
    NSString *text = nil;
    if ([cid isEqualToString:@"date"]) text = record.dateText;
    else if ([cid isEqualToString:@"trigger"]) text = record.trigger;
    else if ([cid isEqualToString:@"dur"]) {
        text = format_duration_short(record.seconds);
        if (record.partial && record.seconds) text = [@"≥" stringByAppendingString:text];
    } else if ([cid isEqualToString:@"units"]) {
        text = [NSString stringWithFormat:@"%ld%@", (long)record.unitCount, ordr_tr(@"기", @"", @"体", @"个")];
    } else if ([cid isEqualToString:@"special"]) text = record.special;
    else if ([cid isEqualToString:@"save"]) text = record.snippet;

    NSTextField *cell = [tableView makeViewWithIdentifier:cid owner:self];
    if (!cell) {
        cell = make_label(NSMakeRect(0, 0, tableColumn.width, 20), @"", [NSFont systemFontOfSize:11.5], NSColor.labelColor);
        cell.identifier = cid;
    }
    cell.stringValue = text.length ? text : @"-";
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
