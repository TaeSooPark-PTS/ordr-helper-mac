#!/bin/sh
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)

# Zero-dependency JavaScript unit tests executed via macOS built-in osascript (JXA).
# Validates pure v0.6.0 planner math, shared-inventory non-double-counting, owned-goal
# completion, multi-output recipes, craft-impact guard, team stat delta, and 4-language I18N parity.
osascript -l JavaScript - "$ROOT/src/helper_ui.html" <<'EOF'
ObjC.import('Foundation');

function run(argv) {
  var htmlPath = argv[0];
  var nsStr = $.NSString.stringWithContentsOfFileEncodingError(htmlPath, $.NSUTF8StringEncoding, null);
  if (!nsStr || nsStr.isNil()) {
    throw new Error('Failed to read ' + htmlPath);
  }
  var html = ObjC.unwrap(nsStr);

  function extractBlock(startMarker, endMarker) {
    var s = html.indexOf(startMarker);
    var e = html.indexOf(endMarker);
    if (s < 0 || e < 0 || e <= s) {
      throw new Error('Missing marker block: ' + startMarker + ' .. ' + endMarker);
    }
    return html.slice(s + startMarker.length, e);
  }

  var i18nSrc = extractBlock('// I18N-BEGIN', '// I18N-END');
  var plannerSrc = extractBlock('// PLANNER-BEGIN', '// PLANNER-END');

  // Verify full inline <script> parses cleanly in JavaScriptCore (syntax check)
  var scriptStart = html.indexOf('<script>');
  var scriptEnd = html.lastIndexOf('</script>');
  if (scriptStart < 0 || scriptEnd <= scriptStart) {
    throw new Error('Missing <script> tag');
  }
  var fullScript = html.slice(scriptStart + 8, scriptEnd);
  new Function(fullScript);

  var env = new Function(
    i18nSrc + '\n' + plannerSrc + '\n' +
    'return { I18N, computeTeamStats, simulateCraft, computeCraftStatDelta, ' +
    'makeLeafWeightEstimator, evaluateRecipeCore, evaluateTargetCore, evaluatePlan, evaluateCraftImpact };'
  )();

  function assert(cond, msg) {
    if (!cond) throw new Error('ASSERT FAILED: ' + msg);
  }
  function assertEq(actual, expected, msg) {
    var a = JSON.stringify(actual);
    var e = JSON.stringify(expected);
    if (a !== e) throw new Error('ASSERT EQ FAILED (' + msg + '): got ' + a + ', expected ' + e);
  }

  // 1) Verify 4-language I18N key parity (ko, en, ja, zh)
  var langs = ['ko', 'en', 'ja', 'zh'];
  var baseKeys = Object.keys(env.I18N.ko).sort();
  for (var li = 1; li < langs.length; li++) {
    var lang = langs[li];
    assert(!!env.I18N[lang], 'Missing language: ' + lang);
    var keys = Object.keys(env.I18N[lang]).sort();
    assertEq(keys, baseKeys, 'Top-level I18N keys for ' + lang);
    for (var ki = 0; ki < baseKeys.length; ki++) {
      var k = baseKeys[ki];
      var baseVal = env.I18N.ko[k];
      var langVal = env.I18N[lang][k];
      assertEq(typeof langVal, typeof baseVal, 'Type mismatch for ' + lang + '.' + k);
      if (baseVal && typeof baseVal === 'object') {
        assertEq(Object.keys(langVal).sort(), Object.keys(baseVal).sort(), 'Nested keys for ' + lang + '.' + k);
      }
    }
  }

  // Synthetic ORDR-like catalog for deterministic planner tests
  var units = {
    c1: { id: 'c1', name: '루피', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    c2: { id: 'c2', name: '조로', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    c3: { id: 'c3', name: '나미', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    u1: { id: 'u1', name: '안흔 루피', tier: 'uncommon', armor: 15, slow: 0, stun: true, utility: false },
    u2: { id: 'u2', name: '안흔 조로', tier: 'uncommon', armor: 20, slow: 25, stun: false, utility: false },
    u3: { id: 'u3', name: '안흔 나미', tier: 'uncommon', armor: 0, slow: 35, stun: false, utility: true },
    r1: { id: 'r1', name: '희귀 루피', tier: 'rare', armor: 30, slow: 0, stun: true, utility: false },
    g1: { id: 'g1', name: '초월 루피', tier: 'transcendent', armor: 10, slow: 40, stun: true, utility: false },
    g2: { id: 'g2', name: '초월 조로', tier: 'transcendent', armor: 25, slow: 20, stun: false, utility: false },
    m1: { id: 'm1', name: '복수생산유닛', tier: 'uncommon', armor: 0, slow: 0, stun: false, utility: false },
    m2: { id: 'm2', name: '복수목표유닛', tier: 'rare', armor: 0, slow: 0, stun: false, utility: false },
    rnd: { id: 'rnd', name: '랜덤전용', tier: 'hidden', armor: 0, slow: 0, stun: false, utility: false },
  };

  var recList = [
    { target: 'u1', qty: 1, ingredients: [{ id: 'c1', qty: 2 }] },
    { target: 'u2', qty: 1, ingredients: [{ id: 'c1', qty: 1 }, { id: 'c2', qty: 1 }] },
    { target: 'u3', qty: 1, ingredients: [{ id: 'c3', qty: 2 }] },
    { target: 'r1', qty: 1, ingredients: [{ id: 'u1', qty: 1 }, { id: 'c2', qty: 1 }] },
    { target: 'g1', qty: 1, ingredients: [{ id: 'r1', qty: 1 }, { id: 'c3', qty: 1 }], wood: 5, gold: 0, conditions: [] },
    { target: 'g2', qty: 1, ingredients: [{ id: 'u2', qty: 1 }, { id: 'r1', qty: 1 }], wood: 0, gold: 100, conditions: [] },
    // Multi-output recipe: 1 craft produces 2x m1 from 1x c1
    { target: 'm1', qty: 2, ingredients: [{ id: 'c1', qty: 1 }] },
    { target: 'm2', qty: 1, ingredients: [{ id: 'm1', qty: 2 }] },
    // Random-only (0 unit ingredients)
    { target: 'rnd', qty: 1, ingredients: [] },
  ];

  var recMap = new Map();
  for (var ri = 0; ri < recList.length; ri++) {
    var rec = recList[ri];
    if (!recMap.has(rec.target)) recMap.set(rec.target, []);
    recMap.get(rec.target).push(rec);
  }
  var rankMap = { common: 0, uncommon: 1, rare: 3, hidden: 5, transcendent: 12 };
  var est = env.makeLeafWeightEstimator(recMap);
  var ctx = {
    units: units,
    recipesByTarget: recMap,
    bannedSet: new Set(),
    tierRank: function(t) { return rankMap[t] || 0; },
    estimateWeight: est,
    commonIds: ['c1', 'c2', 'c3'],
  };

  // 2) Shared inventory non-double-counting & priority conflict detection
  var invShared = { r1: 1, c3: 1 }; // Enough for g1 (100% direct), leaves NOTHING for g2!
  var planShared = env.evaluatePlan(['g1', 'g2'], invShared, ctx);
  assertEq(planShared.goals[0].pct, 100, 'Goal #1 should be 100%');
  assert(planShared.goals[0].directReady, 'Goal #1 directReady');
  assertEq(planShared.goals[0].nextStep.id, 'g1', 'Goal #1 nextStep is g1 itself');
  assertEq(planShared.goals[1].pct, 0, 'Goal #2 should NOT double-count r1');
  assert(planShared.goals[1].blockedBy !== null && planShared.goals[1].blockedBy.unitId === 'r1', 'Goal #2 reports r1 claimed by #1');
  assertEq(planShared.combinedMissing, { c1: 3, c2: 2 }, 'Combined missing deduplicated');
  // Leftover must never go negative
  Object.keys(planShared.leftover).forEach(function(k) {
    assert(planShared.leftover[k] >= 0, 'Negative leftover for ' + k);
  });

  // 3) Swapping priority flips who gets r1
  var planSwapped = env.evaluatePlan(['g2', 'g1'], invShared, ctx);
  assert(planSwapped.goals[0].pct > 0, 'Swapped Goal #1 (g2) gets r1');
  assert(planSwapped.goals[1].blockedBy && planSwapped.goals[1].blockedBy.unitId === 'r1', 'Swapped Goal #2 blocked by #1 on r1');

  // 4) Owned goal unit -> marked achieved (100%) and reserved unless another pin needs it
  var planOwned = env.evaluatePlan(['g1', 'g2'], { g1: 1, r1: 1, u2: 1 }, ctx);
  assert(planOwned.goals[0].achieved && planOwned.goals[0].pct === 100, 'Owned goal #1 achieved');
  assert(planOwned.goals[1].directReady && planOwned.goals[1].pct === 100, 'Goal #2 unaffected');

  // Owned sub-goal that IS an ingredient of Goal #2 should NOT starve Goal #2
  var planNestedOwned = env.evaluatePlan(['r1', 'g1'], { r1: 1, c3: 1 }, ctx);
  assert(planNestedOwned.goals[0].achieved, 'Owned r1 marked achieved');
  assert(planNestedOwned.goals[1].directReady, 'g1 can still use owned r1');

  // 5) Priority #1 common-dock preservation badges (miss / locked / surplus / unused)
  // g1 needs c1*2, c2*1, c3*1. Give c1:1 (miss -1), c2:1 (locked), c3:3 (surplus +2)
  var planDock = env.evaluatePlan(['g1'], { c1: 1, c2: 1, c3: 3 }, ctx);
  assertEq(planDock.primaryCommonStatus.c1, { state: 'miss', qty: 1 }, 'c1 miss -1');
  assertEq(planDock.primaryCommonStatus.c2, { state: 'locked', qty: 1 }, 'c2 locked');
  assertEq(planDock.primaryCommonStatus.c3, { state: 'surplus', qty: 2 }, 'c3 surplus +2');

  // 6) Next-step intermediate recommendation + Craft impact (help vs hurt) + Goal #1 pct invariant
  var invStep = { c1: 2, c2: 1, c3: 0 }; // u1 (needs 2*c1) is directReady & needed for g1; u2 (needs c1+c2) hurts g1!
  var planStep = env.evaluatePlan(['g1'], invStep, ctx);
  assert(planStep.goals[0].nextStep && planStep.goals[0].nextStep.id === 'u1', 'Next step for g1 should be u1');
  // Crafting u1 must NOT raise g1 pct (leaf weight moves from children to parent) and must be classified as 'help'
  var afterU1 = env.evaluatePlan(['g1'], env.simulateCraft(invStep, recMap.get('u1')[0]), ctx);
  assert(afterU1.goals[0].pct <= planStep.goals[0].pct, 'Crafting sub-unit does not artificially inflate goal #1 pct');
  var impU1 = env.evaluateCraftImpact('u1', recMap.get('u1')[0], invStep, planStep, ctx);
  assert(impU1 && impU1.kind === 'help', 'u1 should have green help badge');
  var impU2 = env.evaluateCraftImpact('u2', recMap.get('u2')[0], invStep, planStep, ctx);
  assert(impU2 && impU2.kind === 'hurt' && impU2.worstDeltaPct < 0 && impU2.hurtGoalId === 'g1', 'u2 must trigger hurt warning on g1');

  // 7) Multi-output recipe (qty=2): 1x c1 satisfies 2x m1 -> m2 is 100% chainReady!
  var evMulti = env.evaluateTargetCore('m2', { c1: 1 }, recMap, est);
  assertEq(evMulti.pct, 100, 'Multi-output recipe m2 should be 100% with 1x c1');
  assert(evMulti.chainReady, 'Multi-output recipe m2 should be chainReady');

  // 8) Random-only (0 ingredients) never shows 100%
  var evRnd = env.evaluateTargetCore('rnd', { c1: 9 }, recMap, est);
  assertEq(evRnd.pct, 0, 'Random-only unit pct must remain 0');
  assert(!evRnd.hasUnitIngs, 'Random-only unit hasUnitIngs must be false');

  // 9) What-if team stat preview (computeTeamStats + computeCraftStatDelta)
  // Crafting g1 consumes r1 (armor 30, stun) + c3 (0) and adds g1 (armor 10, slow 40, stun)
  // Net: armor 30 -> 10 (dArmor -20, hasLoss=true), slow 0 -> 40 (+40), stun 1 -> 1 (0)
  var deltaG1 = env.computeCraftStatDelta(recMap.get('g1')[0], { r1: 1, c3: 1 }, units);
  assertEq(deltaG1.before.totalArmor, 30, 'Before armor 30');
  assertEq(deltaG1.after.totalArmor, 10, 'After armor 10');
  assertEq(deltaG1.dArmor, -20, 'Armor delta -20');
  assertEq(deltaG1.dSlow, 40, 'Slow delta +40');
  assertEq(deltaG1.dStun, 0, 'Stun delta 0');
  assert(deltaG1.hasLoss, 'Armor drop must set hasLoss=true');

  // Duplicate armor unit protection: having 2x r1 and consuming 1x r1 keeps r1's armor 30 AND adds g1's 10 -> 40!
  var deltaDup = env.computeCraftStatDelta(recMap.get('g1')[0], { r1: 2, c3: 1 }, units);
  assertEq(deltaDup.before.totalArmor, 30, 'Dup before armor 30');
  assertEq(deltaDup.after.totalArmor, 40, 'Dup after armor 40');
  assert(!deltaDup.hasLoss, 'No loss when spare r1 remains');

  // 10) Unit missing from new map does not crash plan evaluation
  var planMissingMap = env.evaluatePlan(['ZZZZ', 'g1'], { r1: 1, c3: 1 }, ctx);
  assert(planMissingMap.goals[0].missingFromMap, 'Unknown pin marked missingFromMap');
  assertEq(planMissingMap.goals[1].pct, 100, 'Second valid pin still evaluated');

  return 'OK: 10 planner & 4-language I18N test suites passed';
}
EOF
