#pragma once

#import <Foundation/Foundation.h>

// Read-only projection of a saved match. Never writes back to the Rust history files.
@interface ORDRClear : NSObject
@property (readonly) NSString *sessionID;
@property (readonly) NSDate *date;
@property (readonly) NSString *dateText;
@property (readonly) NSString *trigger;
@property (readonly) NSInteger seconds;
@property (readonly) BOOL partial;
@property (readonly) NSInteger unitCount;
@property (readonly) NSString *special;
@property (readonly) NSString *snippet;
@property (readonly) NSString *details;
- (instancetype)initWithRecord:(NSDictionary *)record formatter:(NSDateFormatter *)formatter;
- (BOOL)matchesQuery:(NSString *)query since:(NSDate *)start withSaveOnly:(BOOL)saveOnly;
@end

NSArray<ORDRClear *> *read_clear_history(NSArray<NSString *> *paths, BOOL *incomplete);
NSString *clear_history_csv(NSArray<ORDRClear *> *rows);
