#import "menubar_internal.h"
#include <assert.h>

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
