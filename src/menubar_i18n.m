// Zero-dependency 4-language localization (Korean / English / Japanese / Simplified Chinese).
// Automatically follows macOS system preferred language, with optional user override stored in
// NSUserDefaults (`ORDRHelperLanguage`: "auto" | "ko" | "en" | "ja" | "zh").
#import "menubar_internal.h"

NSString *const kLanguagePrefKey = @"ORDRHelperLanguage";

static NSInteger g_test_lang_override = -1;

static ORDRLang lang_from_code(NSString *code) {
    if (!code || code.length == 0) return ORDRLangEn;
    NSString *low = [code lowercaseString];
    if ([low hasPrefix:@"ko"]) return ORDRLangKo;
    if ([low hasPrefix:@"ja"]) return ORDRLangJa;
    if ([low hasPrefix:@"zh"]) return ORDRLangZh;
    return ORDRLangEn;
}

ORDRLang ordr_detect_system_lang(void) {
    NSArray<NSString *> *langs = [NSLocale preferredLanguages];
    if (langs.count > 0) {
        return lang_from_code(langs[0]);
    }
    return ORDRLangKo;
}

NSString *ordr_saved_lang_pref(void) {
    NSString *v = [[NSUserDefaults standardUserDefaults] stringForKey:kLanguagePrefKey];
    if ([v isEqualToString:@"ko"] || [v isEqualToString:@"en"] ||
        [v isEqualToString:@"ja"] || [v isEqualToString:@"zh"]) {
        return v;
    }
    return @"auto";
}

ORDRLang ordr_current_lang(void) {
    if (g_test_lang_override >= 0 && g_test_lang_override <= 3) {
        return (ORDRLang)g_test_lang_override;
    }
    NSString *pref = ordr_saved_lang_pref();
    if ([pref isEqualToString:@"auto"]) {
        return ordr_detect_system_lang();
    }
    return lang_from_code(pref);
}

void ordr_set_lang_override_for_test(int32_t lang_or_neg1) {
    g_test_lang_override = (NSInteger)lang_or_neg1;
}

NSString *ordr_lang_code_str(ORDRLang lang) {
    switch (lang) {
        case ORDRLangKo: return @"ko";
        case ORDRLangEn: return @"en";
        case ORDRLangJa: return @"ja";
        case ORDRLangZh: return @"zh";
    }
    return @"en";
}

NSString *ordr_tr(NSString *ko, NSString *en, NSString *ja, NSString *zh) {
    switch (ordr_current_lang()) {
        case ORDRLangKo: return ko;
        case ORDRLangEn: return en;
        case ORDRLangJa: return ja;
        case ORDRLangZh: return zh;
    }
    return en;
}

int32_t menubar_get_lang(void) {
    @autoreleasepool {
        return (int32_t)ordr_current_lang();
    }
}
