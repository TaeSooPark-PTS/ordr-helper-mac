#import "menubar_internal.h"

static const CGKeyCode kKeyReturn = 0x24;
static const CGKeyCode kKeyAnsiV = 0x09;

/// Delay after the final Enter before the user's previous clipboard is put back, giving
/// Warcraft III time to finish handling the paste.
static const int64_t kClipboardRestoreDelayMs = 350;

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

/// Deep-copies every item/type currently on the pasteboard so it can be restored later.
static NSArray<NSPasteboardItem *> *snapshot_pasteboard_items(NSPasteboard *pb) {
    NSMutableArray<NSPasteboardItem *> *out = [NSMutableArray array];
    for (NSPasteboardItem *item in pb.pasteboardItems ?: @[]) {
        NSPasteboardItem *copy = [[NSPasteboardItem alloc] init];
        BOOL any = NO;
        for (NSPasteboardType type in item.types) {
            NSData *data = [item dataForType:type];
            if (data) {
                [copy setData:data forType:type];
                any = YES;
            }
        }
        if (any) {
            [out addObject:copy];
        }
    }
    return out;
}

/// Puts the saved clipboard back, unless something else was copied in the meantime.
static void restore_pasteboard_items(NSArray<NSPasteboardItem *> *saved, NSInteger expectedChangeCount) {
    NSPasteboard *pb = [NSPasteboard generalPasteboard];
    if (pb.changeCount != expectedChangeCount) {
        return;
    }
    [pb clearContents];
    if (saved.count > 0) {
        [pb writeObjects:saved];
    }
}

static void set_postchat_status(NSString *cmd, NSString *detail) {
    if (g_controller) {
        NSString *prefix = ordr_tr(@"최근 ⚒", @"Last ⚒", @"直近 ⚒", @"最近 ⚒");
        [g_controller setPostchatText:[NSString stringWithFormat:@"%@: %@ (%@)", prefix, cmd, detail]];
    }
}

static void wait_and_type_in_wc3(NSRunningApplication *wc3,
                                 NSString *cmd,
                                 NSArray<NSPasteboardItem *> *savedClipboard,
                                 NSInteger ourChangeCount,
                                 int remainingAttempts) {
    if (!wc3 || wc3.terminated) {
        set_postchat_status(cmd, ordr_tr(@"워3 종료됨 → 클립보드 복사됨", @"WC3 closed → copied", @"WC3終了 → コピー済", @"魔兽已退出 → 已复制"));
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
            if (!wc3.active) {
                // Focus left mid-sequence: keep the command on the clipboard for a manual paste.
                set_postchat_status(cmd, ordr_tr(@"포커스 이탈 → 클립보드 복사됨", @"Focus lost → copied", @"フォーカス外れ → コピー済", @"窗口失焦 → 已复制"));
                return;
            }
            send_key_event(kKeyReturn, 0);
            set_postchat_status(cmd, ordr_tr(@"워3 자동 입력됨", @"Auto-typed in WC3", @"WC3へ自動入力済", @"已自动输入到魔兽"));
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(kClipboardRestoreDelayMs * (int64_t)NSEC_PER_MSEC)),
                           dispatch_get_main_queue(), ^{
                restore_pasteboard_items(savedClipboard, ourChangeCount);
            });
        });
        return;
    }
    if (remainingAttempts <= 0) {
        set_postchat_status(cmd, ordr_tr(@"워3 포커스 실패 → 클립보드 복사됨", @"Focus failed → copied", @"切替失敗 → コピー済", @"切换失败 → 已复制"));
        return;
    }
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(40 * NSEC_PER_MSEC)),
                   dispatch_get_main_queue(), ^{
        wait_and_type_in_wc3(wc3, cmd, savedClipboard, ourChangeCount, remainingAttempts - 1);
    });
}

/// Copies `utf8_cmd` to the clipboard and, when allowed, types it into Warcraft III.
/// Returns 2 if auto-typing was started, 1 if the command was only copied, 0 on bad input.
/// May be called from any thread (HTTP worker or main): AppKit work runs on the main queue.
int32_t menubar_post_chat(int32_t wc3_pid, const char *utf8_cmd, int32_t want_auto_type) {
    if (!utf8_cmd) return 0;
    @autoreleasepool {
        NSString *cmd = [NSString stringWithUTF8String:utf8_cmd];
        if (!cmd || cmd.length == 0) return 0;

        BOOL trusted = AXIsProcessTrusted();
        BOOL hasUI = (g_controller != nil);
        BOOL willType = hasUI && (want_auto_type != 0) && (wc3_pid > 0) && trusted;

        if (!hasUI) {
            // Headless mode has no AppKit run loop to dispatch onto: copy directly.
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            [pb clearContents];
            [pb setString:cmd forType:NSPasteboardTypeString];
            return 1;
        }

        dispatch_async(dispatch_get_main_queue(), ^{
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            // Only auto-typing restores the old clipboard; in copy mode the user pastes it themselves.
            NSArray<NSPasteboardItem *> *saved = willType ? snapshot_pasteboard_items(pb) : nil;
            [pb clearContents];
            [pb setString:cmd forType:NSPasteboardTypeString];
            NSInteger ourChangeCount = pb.changeCount;

            if (willType) {
                set_postchat_status(cmd, ordr_tr(@"워3 전환 중…", @"Switching to WC3…", @"WC3へ切替中…", @"正在切换到魔兽…"));
            } else if (want_auto_type != 0 && !trusted) {
                set_postchat_status(cmd, ordr_tr(@"권한 없음 → 클립보드 복사됨", @"No permission → copied", @"権限なし → コピー済", @"无权限 → 已复制"));
            } else {
                set_postchat_status(cmd, ordr_tr(@"클립보드 복사됨", @"Copied to clipboard", @"コピーしました", @"已复制到剪贴板"));
            }

            if (willType) {
                NSRunningApplication *wc3 =
                    [NSRunningApplication runningApplicationWithProcessIdentifier:(pid_t)wc3_pid];
                if (wc3 && !wc3.terminated) {
                    [wc3 activateWithOptions:NSApplicationActivateAllWindows];
                    wait_and_type_in_wc3(wc3, cmd, saved, ourChangeCount, 16);
                } else {
                    set_postchat_status(cmd, ordr_tr(@"워3 미실행 → 클립보드 복사됨", @"WC3 not running → copied", @"WC3未起動 → コピー済", @"魔兽未运行 → 已复制"));
                }
            }
        });

        return willType ? 2 : 1;
    }
}
