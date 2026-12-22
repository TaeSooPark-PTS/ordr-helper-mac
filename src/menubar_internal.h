// Shared declarations for the macOS menu bar UI, split across:
//   menubar.m          core controller: status menu, mini window, quick commands, settings, FFI
//   menubar_i18n.m     4-language auto-detection & localization (KO / EN / JA / ZH)
//   menubar_overlay.m  on-demand WKWebView overlay (category Overlay)
//   menubar_clears.m   clear history & stats window (category Clears)
//   menubar_saves.m    save backup & restore window (category Saves)
//   menubar_chat.m     ⚒ postchat: clipboard + optional auto-typing into Warcraft III
//   menubar_login.m    "launch at login" (SMAppService with legacy LaunchAgent fallback)
#pragma once

#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>
#import "clear_history.h"

#ifndef ORDR_VERSION
#define ORDR_VERSION "dev"
#endif

typedef void (*VoidCallback)(void);
typedef void (*BoolCallback)(int32_t);
typedef void (*StrCallback)(const char *);

typedef NS_ENUM(int32_t, ORDRLang) {
    ORDRLangKo = 0,
    ORDRLangEn = 1,
    ORDRLangJa = 2,
    ORDRLangZh = 3,
};

// Localization (menubar_i18n.m)
extern NSString *const kLanguagePrefKey;
ORDRLang ordr_detect_system_lang(void);
NSString *ordr_saved_lang_pref(void);
ORDRLang ordr_current_lang(void);
void ordr_set_lang_override_for_test(int32_t lang_or_neg1);
NSString *ordr_lang_code_str(ORDRLang lang);
NSString *ordr_tr(NSString *ko, NSString *en, NSString *ja, NSString *zh);
int32_t menubar_get_lang(void);

// Rust callbacks (set once in menubar_run, defined in menubar.m)
extern VoidCallback g_on_rescan;
extern VoidCallback g_on_quit;
extern BoolCallback g_on_autochat_changed;
extern BoolCallback g_on_guard_changed;
extern BoolCallback g_on_lang_changed;
extern VoidCallback g_on_manual_clear;
extern StrCallback g_on_quick_chat;
extern VoidCallback g_on_open_rules;

// Anti-disconnect session guard (menubar_guard.m)
void menubar_set_session_guard(int32_t active);

// Shared constants (defined in menubar.m)
extern NSString *const kLocalHelperURL;
extern NSString *const kTmoHelperURL;
extern NSString *const kAutoChatPrefKey;
extern NSString *const kGuardPrefKey;
extern NSString *const kOverlayAlphaPrefKey;
extern NSString *const kOverlayFramePrefKey;
extern NSString *const kOverlayHudFramePrefKey;
extern NSString *const kOverlayHudModePrefKey;
extern NSString *const kQuickCmdsPrefKey;
extern NSString *const kAppSupportRelDir;
extern NSString *const kClearsRelPath;
extern NSString *const kClearsArchiveRelPath;

// UI helpers (menubar.m)
NSTextField *make_label(NSRect frame, NSString *text, NSFont *font, NSColor *color);
NSView *make_card(NSRect frame);
NSButton *make_button(NSRect frame, NSString *title, id target, SEL action);

// Login item (menubar_login.m)
BOOL is_login_item_installed(void);
BOOL login_item_requires_approval(void);
/// `interactive`: the user toggled the setting (may open System Settings for approval).
BOOL set_login_item_enabled(BOOL enabled, BOOL interactive);

@interface OrdrFlippedView : NSView
@end

@interface OrdrMenuController : NSObject <NSApplicationDelegate, NSWindowDelegate, NSTableViewDataSource, NSTableViewDelegate>
// Menu bar items
@property (strong) NSStatusItem *statusItem;
@property (strong) NSMenuItem *overlayToggleMenuItem;
@property (strong) NSMenuItem *overlayHudMenuItem;
@property (strong) NSMenuItem *overlayClickThroughMenuItem;
@property (strong) NSMenuItem *stateLine;
@property (strong) NSMenuItem *extraLine;
@property (strong) NSMenuItem *clearsLine;
@property (strong) NSMenuItem *savesLine;
@property (strong) NSMenuItem *postchatLine;
@property (strong) NSMenuItem *serverLine;
@property (strong) NSMenuItem *offsetLine;
@property (strong) NSMenuItem *autoChatItem;
@property (strong) NSMenuItem *guardItem;
@property (strong) NSMenuItem *loginItem;
@property (strong) NSMenuItem *langMenuItem;
@property (strong) NSArray<NSMenuItem *> *langOptionItems;

// Mini GUI window & controls
@property (strong) NSWindow *panelWindow;
@property (strong) NSTextField *winDotLabel;
@property (strong) NSTextField *winBadgeLabel;
@property (strong) NSTextField *winStateLabel;
@property (strong) NSTextField *winExtraLabel;
@property (strong) NSTextField *winServerLabel;
@property (strong) NSTextField *winOffsetLabel;
@property (strong) NSButton *winOverlayBtn;
@property (strong) NSButton *winHudBtn;
@property (strong) NSSlider *winOverlayAlphaSlider;
@property (strong) NSTextField *winOverlayAlphaLabel;
@property (strong) NSButton *winOverlayClickThroughCheck;
@property (strong) NSView *winQuickBarContainer;
@property (strong) NSButton *winAutoChatCheck;
@property (strong) NSTextField *winAutoChatSubLabel;
@property (strong) NSTextField *winPostchatLabel;
@property (strong) NSButton *winGuardCheck;
@property (strong) NSButton *winLoginCheck;
@property (strong) NSTextField *winClearsLabel;
@property (strong) NSTextField *winSavesLabel;

// On-demand floating WKWebView overlay (nil when closed -> 0 MB extra RAM)
@property (strong) NSPanel *overlayPanel;
@property (strong) WKWebView *overlayWebView;
@property (strong) NSSlider *overlayBarSlider;
@property (strong) NSTextField *overlayBarAlphaLabel;
@property (strong) NSButton *overlayBarHudBtn;
@property (strong) NSButton *overlayBarClickThroughBtn;
@property (strong) NSTextField *overlayBarAlphaTitle;
@property (strong) NSView *overlayQuickBarContainer;
@property (assign) double overlayAlpha;
@property (assign) BOOL overlayClickThrough;
@property (assign) BOOL overlayHudMode;
@property (assign) BOOL overlaySwitchingMode;

// Quick commands
@property (strong) NSArray<NSString *> *quickCommands;

// Clear History & Stats Window
@property (strong) NSWindow *clearsWindow;
@property (strong) NSTableView *clearsTable;
@property (strong) NSTextField *statTotalVal;
@property (strong) NSTextField *statFastestVal;
@property (strong) NSTextField *statAvgVal;
@property (strong) NSTextField *clearsFeedbackLabel;
@property (strong) NSArray<ORDRClear *> *allClears;
@property (strong) NSArray<ORDRClear *> *clearRows;
@property (strong) NSSearchField *clearSearch;
@property (strong) NSPopUpButton *clearPeriod;
@property (strong) NSButton *clearSaveOnly;
@property (strong) NSButton *clearExport;
@property (strong) NSTextView *clearDetails;
@property (strong) NSTextField *clearCount;
@property (assign) BOOL historyIncomplete;

// Save Backup Manager Window
@property (strong) NSWindow *savesWindow;
@property (strong) NSTableView *savesTable;
@property (strong) id savesSource;
@property (strong) NSDictionary *savesData;
@property (strong) NSTextField *savesProfileLabel;
@property (strong) NSButton *savesAutoCheck;
@property (strong) NSTextField *savesLocalPath;
@property (strong) NSTextField *savesMirrorPath;
@property (strong) NSTextField *savesMirrorBadge;
@property (strong) NSButton *savesMirrorClear;
@property (strong) NSButton *savesRestoreBtn;
@property (strong) NSTextField *savesFeedback;
@property (assign) BOOL savesRestoring;
@property (assign) NSUInteger savesRestoreToken;
@property (copy) NSString *savesSummary;
@property (assign) BOOL savesSummaryWarning;
@property (assign) BOOL savesNoteActive;
@property (assign) NSUInteger savesNoteToken;

// Carbon Global HotKeys (zero extra permissions required)
@property (assign) EventHandlerRef hotKeyHandler;
@property (assign) EventHotKeyRef hotKeyOverlayRef;
@property (assign) EventHotKeyRef hotKeyClickThroughRef;
@property (assign) EventHotKeyRef hotKeyHudRef;

// Core (menubar.m)
- (void)registerGlobalHotKeys;
- (void)unregisterGlobalHotKeys;
- (void)handleHotKeyId:(UInt32)hkId;
- (void)buildStatusBarMenu;
- (void)buildMiniWindow;
- (void)populateQuickButtonsInContainer:(NSView *)container height:(CGFloat)h;
- (void)rebuildQuickCommandButtons;
- (void)quickCommandClicked:(id)sender;
- (void)editQuickCommands:(id)sender;
- (void)showWindow:(id)sender;
- (void)applyAutoChatState:(BOOL)enabled notifyRust:(BOOL)notify;
- (void)applyGuardState:(BOOL)enabled notifyRust:(BOOL)notify;
- (void)applyLoginItemState:(BOOL)enabled;
- (void)setAutoChatEnabled:(BOOL)next;
- (void)toggleAutoChat:(id)sender;
- (void)toggleAutoChatFromWindow:(id)sender;
- (void)setGuardEnabledUI:(BOOL)next;
- (void)toggleGuard:(id)sender;
- (void)toggleGuardFromWindow:(id)sender;
- (void)selectLanguageFromMenu:(id)sender;
- (void)refreshLocalizedUI;
- (void)setLoginItemEnabledUI:(BOOL)next;
- (void)toggleLoginItem:(id)sender;
- (void)toggleLoginItemFromWindow:(id)sender;
- (void)setPostchatText:(NSString *)text;
- (void)openAccessibilitySettings:(id)sender;
- (void)openLocalHelper:(id)sender;
- (void)openTmoHelper:(id)sender;
- (void)openMapCacheFolder:(id)sender;
- (void)triggerOpenRules:(id)sender;
- (void)triggerManualClear:(id)sender;
- (void)openMapsFolder:(id)sender;
- (void)triggerRescan:(id)sender;
- (void)quitApp:(id)sender;
@end

@interface OrdrMenuController (Overlay) <WKScriptMessageHandler>
- (void)openOverlay;
- (void)destroyOverlay;
- (void)saveCurrentOverlayFrame;
- (void)syncOverlayControls;
- (void)toggleOverlay:(id)sender;
- (void)setOverlayHudMode:(BOOL)hud syncWeb:(BOOL)syncWeb;
- (void)toggleOverlayHudMode:(id)sender;
- (void)overlayAlphaChanged:(id)sender;
- (void)toggleOverlayClickThrough:(id)sender;
- (void)toggleOverlayClickThroughFromWindow:(id)sender;
- (void)reloadOverlay:(id)sender;
@end

@interface OrdrMenuController (Clears)
- (void)buildClearsWindowIfNeeded;
- (void)showClearsWindow:(id)sender;
- (void)refreshClearsAction:(id)sender;
- (void)reloadClearsWindowData;
- (void)filterClears:(id)sender;
- (void)exportClears:(id)sender;
- (void)copySelectedClear:(id)sender;
- (void)openClearsLog:(id)sender;
@end

@interface OrdrMenuController (Saves)
- (void)buildSavesWindowIfNeeded;
- (void)showSavesWindow:(id)sender;
- (void)reloadSavesWindowData;
- (void)applySavesSnapshot:(NSDictionary *)data;
- (void)applySavesSummary:(NSString *)line warning:(BOOL)warning;
- (void)backupSavesNow:(id)sender;
- (NSString *)selectedSaveID;
- (void)selectSaveWithID:(NSString *)backupID;
- (NSAlert *)restoreAlertForSave:(NSDictionary *)backup;
@end

extern OrdrMenuController *g_controller;
