#import "menubar_internal.h"
#include <assert.h>

// Rust side of the save backup FFI is not linked here. The window must only reach it from actions.
char *ordr_saves_snapshot_json(void) { return NULL; }
char *ordr_saves_backup_now(void) { return NULL; }
char *ordr_saves_restore(const char *backup_id) { return NULL; }
int32_t ordr_saves_set_auto_backup(int32_t enabled) { return 0; }
char *ordr_saves_set_mirror_dir(const char *path) { return NULL; }
char *ordr_saves_refresh_json(void) { return NULL; }
void ordr_free_str(char *ptr) { free(ptr); }

/// No view may leave its card, window or overlap another one.
static void check_layout(NSView *root) {
    NSMutableArray<NSView *> *parents = [NSMutableArray arrayWithObject:root];
    for (NSView *v in root.subviews) {
        if ([v isKindOfClass:NSBox.class]) [parents addObject:((NSBox *)v).contentView];
    }
    for (NSView *parent in parents) {
        for (NSView *a in parent.subviews) {
            assert(a.frame.size.width > 0 && a.frame.size.height > 0);
            assert(NSContainsRect(parent.bounds, a.frame));
            for (NSView *b in parent.subviews) {
                assert(a == b || !NSIntersectsRect(a.frame, b.frame));
            }
        }
    }
}

static void test_saves_window(OrdrMenuController *ui) {
    NSMutableDictionary *backup = [@{@"id": @"1766000000_abcdef12_0", @"profileName": @"Tester#1",
                                     @"relDir": @"ORDR2/ORDR2_Tester#1", @"kind": @"auto",
                                     @"complete": @YES, @"fileCount": @19, @"totalBytes": @4096,
                                     @"backedUpUnix": @1766000000, @"source": @"both"} mutableCopy];
    NSMutableDictionary *newer = [backup mutableCopy];
    newer[@"id"] = @"1766000100_abcdef13_0";
    NSMutableDictionary *data = [@{@"autoBackup": @YES, @"mirrorDir": NSNull.null, @"mirrorState": @"unset",
                                   @"localBackupDir": @"/tmp/save_backups", @"backups": @[backup],
                                   @"profiles": @[@{@"profileName": @"Tester#1", @"expectedChunks": @17,
                                                    @"presentChunks": @17, @"complete": @YES}]} mutableCopy];
    [ui buildSavesWindowIfNeeded];
    assert([ui.savesProfileLabel.stringValue containsString:@"대기 중"]);
    [ui applySavesSnapshot:data];
    assert([ui.savesProfileLabel.stringValue containsString:@"17/17"]);
    assert([ui.savesProfileLabel.stringValue containsString:@"정상"]);
    assert(ui.savesTable.numberOfRows == 1 && !ui.savesRestoreBtn.enabled && !ui.savesMirrorClear.enabled);
    [ui.savesTable selectRowIndexes:[NSIndexSet indexSetWithIndex:0] byExtendingSelection:NO];
    assert(ui.savesRestoreBtn.enabled);

    // A newer backup arriving must not move the selection to a different backup.
    data[@"backups"] = @[newer, backup];
    data[@"profiles"] = @[@{@"profileName": @"Tester#1", @"expectedChunks": NSNull.null, @"complete": @NO}];
    data[@"mirrorDir"] = @"/Volumes/SSD";
    data[@"mirrorStatus"] = @"offline";
    [ui applySavesSnapshot:data];
    assert(ui.savesTable.numberOfRows == 2 && ui.savesTable.selectedRow == 1);
    assert([ui.savesProfileLabel.stringValue containsString:@"불완전"]);
    assert(ui.savesMirrorClear.enabled && [ui.savesMirrorBadge.stringValue isEqual:@"offline"]);

    // An answer that was overtaken by a newer one is ignored.
    data[@"revision"] = @5;
    [ui applySavesSnapshot:data];
    [ui applySavesSnapshot:@{@"revision": @4, @"backups": @[]}];
    assert(ui.savesTable.numberOfRows == 2 && [[ui selectedSaveID] isEqual:backup[@"id"]]);

    // The confirmation names the exact folder and warns about damaged copies only.
    NSMutableDictionary *torn = [backup mutableCopy];
    torn[@"complete"] = @NO;
    torn[@"backedUpUnix"] = @0;
    for (int32_t lang = ORDRLangKo; lang <= ORDRLangZh; lang++) {
        ordr_set_lang_override_for_test(lang);
        NSAlert *healthy = [ui restoreAlertForSave:backup], *damaged = [ui restoreAlertForSave:torn];
        assert([healthy.messageText containsString:@"Tester#1"]);
        assert([healthy.informativeText containsString:@"ORDR2/ORDR2_Tester#1"]);
        assert(![healthy.informativeText containsString:@"⚠"] && [damaged.informativeText containsString:@"⚠"]);
        assert([damaged.messageText hasSuffix:@"· -"]);
    }

    // Every language fits at the default and at the minimum window size.
    for (int32_t lang = ORDRLangKo; lang <= ORDRLangZh; lang++) {
        ordr_set_lang_override_for_test(lang);
        ui.savesWindow = nil;
        [ui buildSavesWindowIfNeeded];
        [ui buildMiniWindow];
        check_layout(ui.panelWindow.contentView);
        assert(NSEqualSizes(ui.savesWindow.contentView.frame.size, NSMakeSize(680, 480)));
        check_layout(ui.savesWindow.contentView);
        assert(NSEqualSizes(ui.savesWindow.contentMinSize, NSMakeSize(640, 400)));
        [ui.savesWindow setContentSize:NSMakeSize(640, 400)];
        assert(NSEqualSizes(ui.savesWindow.contentView.frame.size, NSMakeSize(640, 400)));
        check_layout(ui.savesWindow.contentView);
    }
    ordr_set_lang_override_for_test(ORDRLangKo);
}

static void write_records(NSString *path, NSArray *records) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:records options:0 error:nil];
    assert([data writeToFile:path atomically:YES]);
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        assert(argc == 2);
        NSString *dir = @(argv[1]);
        NSString *active = [dir stringByAppendingPathComponent:@"clears.json"];
        NSString *archive = [dir stringByAppendingPathComponent:@"clears_archive.json"];
        NSArray *paths = @[active, archive];
        BOOL incomplete;
        assert(read_clear_history(paths, &incomplete).count == 0 && !incomplete);

        NSDictionary *legacy = @{@"session_id": @"old", @"duration_sec": @180,
                                 @"cleared_at_iso": @"2020-12-31T15:00:00Z"};
        NSDictionary *partial = @{@"session_id": @"mid", @"duration_partial": @YES, @"duration_sec": @30,
                                  @"save_snippet": NSNull.null, @"record_items": @[NSNull.null, @"AI00"]};
        NSDate *today = [NSCalendar.currentCalendar startOfDayForDate:NSDate.date];
        NSDictionary *recent = @{@"session_id": @"private-id", @"cleared_at_unix": @(today.timeIntervalSince1970),
                                 @"trigger": @"memory_victory+custom_map_data", @"duration_sec": @120,
                                 @"owned_unit_total": @3, @"units": @{@"z002": @1, @"A001": @2},
                                 @"record_items": @[@"AI00", @"AI21"], @"gorosei": @[@"장로"],
                                 @"abilities": @[@"\t=1+1"], @"evolution_code": @"2enA", @"banned": @[@"밴,\"코드\""],
                                 @"save_snippet": @"private-save", @"save_file": @"private-file"};
        write_records(active, @[partial, recent]);
        write_records(archive, @[legacy]);
        NSArray<ORDRClear *> *rows = read_clear_history(paths, &incomplete);
        assert(!incomplete && rows.count == 3);
        assert([rows[0].details containsString:@"A001 × 2, z002 × 1"]);
        assert([rows[0] matchesQuery:@"ai21" since:today withSaveOnly:YES]);
        assert([rows[0] matchesQuery:@"장로" since:nil withSaveOnly:NO]);
        assert([rows[0] matchesQuery:@"밴" since:nil withSaveOnly:NO]);
        assert([rows[0] matchesQuery:@"a001" since:nil withSaveOnly:NO]);
        assert(![rows[0] matchesQuery:@"private" since:nil withSaveOnly:NO]);
        assert(![rows[1] matchesQuery:@"" since:nil withSaveOnly:YES]);
        assert(rows[2].date && ![rows[2] matchesQuery:@"" since:today withSaveOnly:NO]);
        NSString *csv = clear_history_csv(rows);
        assert([csv hasPrefix:@"\uFEFF\"일시 (현지)\""]);
        assert(![csv containsString:@"private"]);
        assert([csv containsString:@"\"밴,\"\"코드\"\"\""]);
        assert([csv containsString:@"\"'\t=1+1\""]);
        assert([csv containsString:@"\"30\",\"예\""]);
        assert([csv componentsSeparatedByString:@"\r\n"].count == 5);

        // Build native controls without showing windows, registering hotkeys or accessing user data.
        [NSApplication sharedApplication];
        ordr_set_lang_override_for_test(ORDRLangKo);
        OrdrMenuController *ui = [[OrdrMenuController alloc] init];
        [ui buildClearsWindowIfNeeded];
        [ui syncOverlayControls];
        ui.allClears = rows;
        [ui filterClears:nil];
        assert([ui.statTotalVal.stringValue isEqual:@"3회"]);
        assert([ui.statFastestVal.stringValue isEqual:@"2분 00초"]);
        assert([ui.statAvgVal.stringValue isEqual:@"2분 30초"]);
        assert([ui.clearDetails.string containsString:@"2enA"]);
        [ui.clearsTable selectRowIndexes:[NSIndexSet indexSetWithIndex:1] byExtendingSelection:NO];
        ui.clearSearch.stringValue = @"  ai00 ";
        [ui filterClears:nil];
        assert(ui.clearRows.count == 2 && ui.clearsTable.selectedRow == 1);
        assert([ui.statAvgVal.stringValue isEqual:@"2분 00초"]);
        [ui.clearPeriod selectItemAtIndex:2];
        [ui filterClears:nil];
        assert(ui.clearRows.count == 1 && ui.clearRows[0] == rows[0]);
        [ui.clearPeriod selectItemAtIndex:0];
        ui.clearSaveOnly.state = NSControlStateValueOn;
        [ui filterClears:nil];
        assert(ui.clearRows.count == 1 && ui.clearExport.enabled);
        ui.clearSearch.stringValue = @"absent";
        [ui filterClears:nil];
        assert(ui.clearRows.count == 0 && !ui.clearExport.enabled);
        assert([ui.statAvgVal.stringValue isEqual:@"-"]);
        assert(![ui.clearDetails.string containsString:@"2enA"]);

        test_saves_window(ui);

        // Verify 4-language auto/manual switching on clear stats formatting (EN / JA / ZH).
        ui.clearSearch.stringValue = @"";
        ui.clearSaveOnly.state = NSControlStateValueOff;
        ordr_set_lang_override_for_test(ORDRLangEn);
        [ui filterClears:nil];
        assert([ui.statTotalVal.stringValue isEqual:@"3"]);
        assert([ui.statFastestVal.stringValue isEqual:@"2m 00s"]);
        ordr_set_lang_override_for_test(ORDRLangJa);
        [ui filterClears:nil];
        assert([ui.statTotalVal.stringValue isEqual:@"3回"]);
        assert([ui.statFastestVal.stringValue isEqual:@"2分 00秒"]);
        ordr_set_lang_override_for_test(ORDRLangZh);
        [ui filterClears:nil];
        assert([ui.statTotalVal.stringValue isEqual:@"3次"]);
        assert([ui.statFastestVal.stringValue isEqual:@"2分 00秒"]);
        ordr_set_lang_override_for_test(-1);

        assert([@"[" writeToFile:archive atomically:YES encoding:NSUTF8StringEncoding error:nil]);
        assert(read_clear_history(paths, &incomplete).count == 2 && incomplete);
        write_records(active, @[@{@"duration_sec": NSNull.null, @"units": @[], @"trigger": @7}, @42]);
        assert(read_clear_history(paths, &incomplete).firstObject.seconds == 0 && incomplete);
        puts("Native history tests passed");
    }
    return 0;
}
