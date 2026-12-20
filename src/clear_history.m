#import "clear_history.h"

static NSString *string_value(id value) {
    return [value isKindOfClass:NSString.class] ? value : @"";
}

static NSInteger positive_number(id value) {
    return [value isKindOfClass:NSNumber.class] ? MAX(0, [value integerValue]) : 0;
}

static NSArray<NSString *> *codes(id value) {
    if (![value isKindOfClass:NSArray.class]) return @[];
    NSMutableArray *result = [NSMutableArray array];
    for (id code in value) {
        if (string_value(code).length) [result addObject:code];
    }
    return result;
}

static NSString *unit_list(id value) {
    if (![value isKindOfClass:NSDictionary.class]) return @"";
    NSMutableArray *units = [NSMutableArray array];
    for (NSString *key in [[value allKeys] sortedArrayUsingSelector:@selector(compare:)]) {
        NSInteger count = positive_number(value[key]);
        if (count) [units addObject:[NSString stringWithFormat:@"%@ × %ld", key, (long)count]];
    }
    return [units componentsJoinedByString:@", "];
}

static NSArray<NSString *> *detail_titles(void) {
    return @[@"보유 유닛", @"기록지침", @"오로성", @"어빌리티", @"특수 진화체", @"변질 밴"];
}

@implementation ORDRClear {
    NSArray<NSString *> *_values;
    NSString *_searchText;
}

- (instancetype)initWithRecord:(NSDictionary *)d formatter:(NSDateFormatter *)formatter {
    self = [super init];
    if (!self) return nil;
    _sessionID = string_value(d[@"session_id"]);
    NSInteger ts = positive_number(d[@"cleared_at_unix"]);
    NSString *iso = string_value(d[@"cleared_at_iso"]);
    if (ts > 0 && ts <= 253402300799LL) {
        _date = [NSDate dateWithTimeIntervalSince1970:ts];
    } else if (iso.length) {
        _date = [[[NSISO8601DateFormatter alloc] init] dateFromString:iso];
    }
    _dateText = _date ? [formatter stringFromDate:_date] : iso;
    NSDictionary *triggers = @{@"memory_victory": @"승리감지", @"custom_map_data": @"세이브감지",
                               @"memory_victory+custom_map_data": @"승리+세이브"};
    _trigger = triggers[string_value(d[@"trigger"])] ?: @"수동저장";
    _seconds = positive_number(d[@"duration_sec"]);
    _partial = positive_number(d[@"duration_partial"]) != 0;
    _unitCount = positive_number(d[@"owned_unit_total"]);
    _snippet = string_value(d[@"save_snippet"]);

    NSArray *items = codes(d[@"record_items"]);
    NSString *gorosei = [codes(d[@"gorosei"]) componentsJoinedByString:@"·"];
    NSMutableArray *special = [NSMutableArray array];
    if (gorosei.length) [special addObject:gorosei];
    if (items.count) [special addObject:[NSString stringWithFormat:@"기록 %lu", (unsigned long)items.count]];
    _special = [special componentsJoinedByString:@" / "];
    _values = @[unit_list(d[@"units"]), [items componentsJoinedByString:@"·"], gorosei,
                [codes(d[@"abilities"]) componentsJoinedByString:@"·"], string_value(d[@"evolution_code"]),
                [codes(d[@"banned"]) componentsJoinedByString:@"·"]];
    _searchText = [@[_dateText, _trigger, [_values componentsJoinedByString:@" "]] componentsJoinedByString:@" "];
    return self;
}

- (NSString *)details {
    NSMutableArray *lines = [NSMutableArray array];
    NSArray *titles = detail_titles();
    for (NSUInteger i = 0; i < titles.count; i++) {
        if (_values[i].length) [lines addObject:[NSString stringWithFormat:@"%@   %@", titles[i], _values[i]]];
    }
    return lines.count ? [lines componentsJoinedByString:@"\n"] : @"이 기록에는 상세 정보가 없습니다.";
}

- (BOOL)matchesQuery:(NSString *)query since:(NSDate *)start withSaveOnly:(BOOL)saveOnly {
    if (saveOnly && !_snippet.length) return NO;
    if (start && (!_date || [_date compare:start] == NSOrderedAscending)) return NO;
    return !query.length || [_searchText localizedCaseInsensitiveContainsString:query];
}

- (NSArray<NSString *> *)exportFields {
    // Explicit allowlist: no session identifiers, save codes or local paths.
    return [@[_dateText, _trigger, @(_seconds).stringValue, _partial ? @"예" : @"아니오",
              @(_unitCount).stringValue] arrayByAddingObjectsFromArray:_values];
}
@end

NSArray<ORDRClear *> *read_clear_history(NSArray<NSString *> *paths, BOOL *incomplete) {
    *incomplete = NO;
    NSMutableArray *rows = [NSMutableArray array];
    NSDateFormatter *formatter = [[NSDateFormatter alloc] init];
    formatter.locale = [NSLocale localeWithLocaleIdentifier:@"en_US_POSIX"];
    formatter.dateFormat = @"yyyy-MM-dd HH:mm";
    for (NSString *path in paths) {
        NSError *error = nil;
        NSData *data = [NSData dataWithContentsOfFile:path options:0 error:&error];
        if (!data && [error.domain isEqualToString:NSCocoaErrorDomain] && error.code == NSFileReadNoSuchFileError) continue;
        id json = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
        if (![json isKindOfClass:NSArray.class]) {
            *incomplete = YES;
            continue;
        }
        for (id row in [json reverseObjectEnumerator]) {
            if ([row isKindOfClass:NSDictionary.class]) {
                [rows addObject:[[ORDRClear alloc] initWithRecord:row formatter:formatter]];
            } else {
                *incomplete = YES;
            }
        }
    }
    return rows;
}

static void append_csv_row(NSMutableString *csv, NSArray<NSString *> *fields) {
    NSMutableArray *cells = [NSMutableArray array];
    for (NSString *value in fields) {
        NSString *escaped = [value stringByReplacingOccurrencesOfString:@"\"" withString:@"\"\""];
        // Neutralize spreadsheet formulas, including those preceded by tabs or whitespace.
        NSString *trimmed = [value stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        if (trimmed.length && [@"=+-@＝＋－＠" containsString:[trimmed substringToIndex:1]]) {
            escaped = [@"'" stringByAppendingString:escaped];
        }
        [cells addObject:[NSString stringWithFormat:@"\"%@\"", escaped]];
    }
    [csv appendFormat:@"%@\r\n", [cells componentsJoinedByString:@","]];
}

NSString *clear_history_csv(NSArray<ORDRClear *> *rows) {
    NSMutableString *csv = [NSMutableString stringWithString:@"\uFEFF"]; // UTF-8 BOM for Excel
    append_csv_row(csv, [@[@"일시 (현지)", @"감지", @"시간 (초)", @"부분 측정", @"유닛 수"]
                        arrayByAddingObjectsFromArray:detail_titles()]);
    for (ORDRClear *row in rows) append_csv_row(csv, row.exportFields);
    return csv;
}
