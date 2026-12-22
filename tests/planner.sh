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
    'return { I18N, checkRecipeResources, subtractResources, compareResourceCost, computeTeamStats, simulateCraft, computeCraftStatDelta, ' +
    'makeLeafWeightEstimator, evaluateRecipeCore, evaluateTargetCore, evaluatePlan, evaluateCraftImpact, ' +
    'formatDurationMMSS, encodeBuildCode, decodeBuildCode, checkBuildCompatibility, ' +
    'deriveSmartTemplates, extractClearBuildPins, detectCoachStatDrop, rankHudTopCraftables };'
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

  // 11) Build share code encode/decode (including underscore 4CC like H_01) & map compatibility check
  var code = env.encodeBuildCode(['g1', 'g2', 'g1', 'bad!'], '물리 조합');
  assertEq(code, '', 'encodeBuildCode rejects non-4CC synthetic IDs cleanly');
  var codeReal = env.encodeBuildCode(['H_01', 'H092', 'H_01', 'H091', 'h003'], '방깎|추천');
  assertEq(codeReal, 'ORDR1:H_01,H092,H091|방깎 추천', 'encodeBuildCode allows underscore 4CC, dedups, caps at 3');
  var dec = env.decodeBuildCode(codeReal);
  assertEq(dec, { pins: ['H_01', 'H092', 'H091'], name: '방깎 추천' }, 'decodeBuildCode round-trip');
  assert(env.decodeBuildCode('BAD:H099') === null, 'Reject bad prefix');
  assert(env.decodeBuildCode('ORDR1:H099,bad!') === null, 'Reject invalid 4CC in code');
  var compat = env.checkBuildCompatibility(['g1', 'ZZZZ', 'rnd'], units, recMap);
  assertEq(compat.valid, ['g1'], 'Only craftable unit in current map is valid');
  assertEq(compat.missing, ['ZZZZ', 'rnd'], 'Unknown and random-only flagged incompatible');
  assert(!compat.compatible, 'Partial compatibility sets compatible=false');

  // 12) Deep nested alternative sub-recipe, empty sub-recipe, sibling backtracking & order independence
  // Case A: T -> S, S -> X | C, X -> A | B, owned B:1 => 100% chainReady!
  var deepRecMap = new Map([
    ['X', [
      { target: 'X', qty: 1, ingredients: [{ id: 'A', qty: 1 }] },
      { target: 'X', qty: 1, ingredients: [{ id: 'B', qty: 1 }] },
    ]],
    ['S', [
      { target: 'S', qty: 1, ingredients: [{ id: 'X', qty: 1 }] },
      { target: 'S', qty: 1, ingredients: [{ id: 'C', qty: 1 }] },
    ]],
    ['T', [{ target: 'T', qty: 1, ingredients: [{ id: 'S', qty: 1 }] }]],
  ]);
  var evDeep = env.evaluateTargetCore('T', { B: 1 }, deepRecMap, env.makeLeafWeightEstimator(deepRecMap));
  assertEq(evDeep.pct, 100, 'Deep nested alternative recipe resolves to 100%');
  assert(evDeep.chainReady, 'Deep nested alternative recipe achieves chainReady');
  assertEq(evDeep.leftover.B, 0, 'Deep nested alternative consumes B cleanly');

  // Case B: Empty/random-only sub-recipe X must NEVER evaluate to 100%!
  var emptySubMap = new Map([
    ['X', [{ target: 'X', qty: 1, ingredients: [] }]],
    ['S', [
      { target: 'S', qty: 1, ingredients: [{ id: 'X', qty: 1 }, { id: 'A', qty: 1 }] },
      { target: 'S', qty: 1, ingredients: [{ id: 'C', qty: 1 }] },
    ]],
    ['T', [{ target: 'T', qty: 1, ingredients: [{ id: 'S', qty: 1 }] }]],
  ]);
  var evEmptySub = env.evaluateTargetCore('T', { A: 1 }, emptySubMap, env.makeLeafWeightEstimator(emptySubMap));
  assert(evEmptySub.pct < 100 && !evEmptySub.chainReady && evEmptySub.missingTotal > 0, 'Empty sub-recipe X cannot yield 100%');

  // Case C: Sibling backtracking (T -> S + A, S -> A | B, owned A:1, B:1 => 100% instead of 50%!)
  var sibMap = new Map([
    ['S', [
      { target: 'S', qty: 1, ingredients: [{ id: 'A', qty: 1 }] },
      { target: 'S', qty: 1, ingredients: [{ id: 'B', qty: 1 }] },
    ]],
    ['T', [{ target: 'T', qty: 1, ingredients: [{ id: 'S', qty: 1 }, { id: 'A', qty: 1 }] }]],
  ]);
  var evSib = env.evaluateTargetCore('T', { A: 1, B: 1 }, sibMap, env.makeLeafWeightEstimator(sibMap));
  assertEq(evSib.pct, 100, 'Sibling backtracking picks S->B so sibling A stays available');
  assert(evSib.chainReady && evSib.missingTotal === 0, 'Sibling backtracking reaches 100% with 0 missing');

  // Case D: Alternative recipe ordering must produce identical % (order-independent min leaf weight)
  var ord1 = new Map([
    ['S', [
      { target: 'S', qty: 1, ingredients: [{ id: 'A', qty: 1 }] },
      { target: 'S', qty: 1, ingredients: [{ id: 'B', qty: 4 }] },
    ]],
    ['T', [{ target: 'T', qty: 1, ingredients: [{ id: 'S', qty: 1 }, { id: 'C', qty: 1 }] }]],
  ]);
  var ord2 = new Map([
    ['S', [
      { target: 'S', qty: 1, ingredients: [{ id: 'B', qty: 4 }] },
      { target: 'S', qty: 1, ingredients: [{ id: 'A', qty: 1 }] },
    ]],
    ['T', [{ target: 'T', qty: 1, ingredients: [{ id: 'S', qty: 1 }, { id: 'C', qty: 1 }] }]],
  ]);
  var pOrd1 = env.evaluateTargetCore('T', { S: 1 }, ord1, env.makeLeafWeightEstimator(ord1)).pct;
  var pOrd2 = env.evaluateTargetCore('T', { S: 1 }, ord2, env.makeLeafWeightEstimator(ord2)).pct;
  assertEq(pOrd1, pOrd2, 'Alternative recipe order independence');

  // 13) Live Coach stat-drop detector & duration formatter
  assertEq(env.formatDurationMMSS(842), '14:02', 'MM:SS formatting');
  assert(env.detectCoachStatDrop({ totalOwned: 5, totalArmor: 50, maxSlow: 30 }, { totalOwned: 5, totalArmor: 45, maxSlow: 30 }) === null, 'Small drop ignored');
  var drop = env.detectCoachStatDrop({ totalOwned: 5, totalArmor: 80, maxSlow: 40 }, { totalOwned: 4, totalArmor: 55, maxSlow: 25 });
  assert(drop && drop.dArmor === 25 && drop.dSlow === 15, 'Significant armor/slow drop detected');

  // 14) Smart templates, clear-build extraction, and HUD Top-5 prioritization
  var tpls = env.deriveSmartTemplates(units, recMap, function(t){ return rankMap[t] || 0; });
  assert(tpls.phys.length >= 1 && tpls.magic.length >= 1, 'Smart templates auto-derived');
  var memMap = new Map([['100g', 'g1'], ['200g', 'g2'], ['100c', 'c1']]);
  var restored = env.extractClearBuildPins(['100c', '100g', '200g'], memMap, units, recMap, function(t){ return rankMap[t] || 0; });
  assertEq(restored, ['g2', 'g1'], 'Clear restore extracts highest-tier craftable units');

  var evalMapHud = new Map();
  Object.keys(units).forEach(function(id){ var e = env.evaluateTargetCore(id, invStep, recMap, est); if (e) evalMapHud.set(id, e); });
  var impMapHud = new Map([['u1', impU1], ['u2', impU2]]);
  var hudTop = env.rankHudTopCraftables(['u1', 'u2', 'r1'], units, evalMapHud, impMapHud, new Set(), function(t){ return rankMap[t] || 0; });
  assert(hudTop.length === 2 && hudTop[0].u.id === 'u1' && hudTop[1].u.id === 'u2', 'HUD Top-5 ranks helpful u1 ahead of hurting u2');

  // 15) Live Gold/Lumber affordability & recursive remaining wood/gold calculation (v0.8.0)
  var rcUnknown = env.checkRecipeResources({ wood: 5, gold: 5000 }, null);
  assert(!rcUnknown.known && rcUnknown.affordable && rcUnknown.shortWood === 0 && rcUnknown.shortGold === 0, 'Null resources never falsely block');
  var rcZero = env.checkRecipeResources({ wood: 3, gold: 5000 }, { gold: 0, lumber: 0 });
  assert(rcZero.known && !rcZero.affordable && rcZero.shortWood === 3 && rcZero.shortGold === 5000, 'Zero live resources report exact deficits');
  var rcExact = env.checkRecipeResources({ wood: 5, gold: 5000 }, { gold: 5000, lumber: 5 });
  assert(rcExact.known && rcExact.affordable && rcExact.shortWood === 0 && rcExact.shortGold === 0, 'Exact live resources are affordable');

  var resUnits = {
    b1: { id: 'b1', name: 'Base1', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    b2: { id: 'b2', name: 'Base2', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    leg1: { id: 'leg1', name: 'Legend1', tier: 'legend', armor: 0, slow: 0, stun: false, utility: false },
    leg2: { id: 'leg2', name: 'Legend2', tier: 'legend', armor: 0, slow: 0, stun: false, utility: false },
    lim1: { id: 'lim1', name: 'Limited1', tier: 'limited', armor: 0, slow: 0, stun: false, utility: false },
    tr1: { id: 'tr1', name: 'Trans1', tier: 'transcendent', armor: 0, slow: 0, stun: false, utility: false },
    free1: { id: 'free1', name: 'FreeUnit', tier: 'special', armor: 0, slow: 0, stun: false, utility: false },
  };
  var resRecs = new Map([
    ['leg1', [{ target: 'leg1', qty: 1, wood: 3, gold: 0, ingredients: [{ id: 'b1', qty: 1 }] }]],
    ['leg2', [{ target: 'leg2', qty: 1, wood: 3, gold: 0, ingredients: [{ id: 'b2', qty: 1 }] }]],
    ['lim1', [
      { target: 'lim1', qty: 1, wood: 0, gold: 10000, ingredients: [] },
      { target: 'lim1', qty: 1, wood: 5, gold: 5000, ingredients: [{ id: 'leg1', qty: 1 }] },
    ]],
    ['tr1', [{ target: 'tr1', qty: 1, wood: 0, gold: 0, ingredients: [{ id: 'leg1', qty: 1 }, { id: 'leg2', qty: 1 }] }]],
    ['free1', [{ target: 'free1', qty: 1, wood: 0, gold: 0, ingredients: [{ id: 'b1', qty: 1 }] }]],
  ]);
  var resEst = env.makeLeafWeightEstimator(resRecs);

  // Transcendent tr1 has wood:0 itself, but needs leg1 (wood 3) + leg2 (wood 3) = 6 total wood
  var evTrEmpty = env.evaluateTargetCore('tr1', { b1: 1, b2: 1 }, resRecs, resEst, { gold: 0, lumber: 2 });
  assertEq(evTrEmpty.needWood, 6, 'Recursive needWood sums un-owned Legend sub-steps (3+3=6)');
  assertEq(evTrEmpty.needGold, 0, 'Recursive needGold is 0 for tr1');
  assert(!evTrEmpty.totalResCheck.affordable && evTrEmpty.totalResCheck.shortWood === 4, 'Total remaining wood deficit is 4 when lumber=2');

  // Once leg1 is already owned, its wood:3 must NOT be charged again -> needWood drops to 3!
  var evTrHalf = env.evaluateTargetCore('tr1', { leg1: 1, b2: 1 }, resRecs, resEst, { gold: 0, lumber: 3 });
  assertEq(evTrHalf.needWood, 3, 'Owned intermediate leg1 skips its wood cost (only leg2=3 left)');
  assert(evTrHalf.totalResCheck.affordable, 'Total remaining wood covered when lumber=3');

  // Empty 0-ingredient recipe must not beat real unit recipe for lim1
  var evLimShort = env.evaluateTargetCore('lim1', { leg1: 1 }, resRecs, resEst, { gold: 2000, lumber: 5 });
  assert(evLimShort.hasUnitIngs && evLimShort.directReady && !evLimShort.readyNow && evLimShort.unitsReadyNeedRes, 'lim1 units ready but short on gold');
  assertEq(evLimShort.resCheck.shortGold, 3000, 'lim1 shortGold is 3000');

  // Multi-goal plan aggregates remaining wood & gold cleanly
  var resPlan = env.evaluatePlan(['tr1', 'lim1'], { leg1: 1, b1: 1, b2: 1 }, {
    units: resUnits,
    recipesByTarget: resRecs,
    bannedSet: new Set(),
    tierRank: function(t){ return rankMap[t] || 0; },
    estimateWeight: resEst,
    commonIds: ['b1', 'b2'],
    resources: { gold: 2000, lumber: 4 },
  });
  // tr1 consumes owned leg1 (0 wood) + needs leg2 (3 wood); lim1 then needs leg1 (3 wood) + lim1 itself (5 wood, 5000 gold) -> total 11 wood, 5000 gold
  assertEq(resPlan.combinedNeedWood, 11, 'Multi-goal combinedNeedWood sums remaining wood across goals');
  assertEq(resPlan.combinedNeedGold, 5000, 'Multi-goal combinedNeedGold sums remaining gold across goals');
  assertEq(resPlan.combinedResCheck.shortWood, 7, 'Combined wood deficit is 7');
  assertEq(resPlan.combinedResCheck.shortGold, 3000, 'Combined gold deficit is 3000');

  // HUD Top-5 prioritizes affordable free1 ahead of resource-short lim1
  var resEvalMap = new Map([
    ['lim1', evLimShort],
    ['free1', env.evaluateTargetCore('free1', { b1: 1 }, resRecs, resEst, { gold: 2000, lumber: 5 })],
  ]);
  var hudResTop = env.rankHudTopCraftables(['lim1', 'free1'], resUnits, resEvalMap, new Map(), new Set(), function(t){ return rankMap[t] || 0; });
  assert(hudResTop.length === 2 && hudResTop[0].u.id === 'free1' && hudResTop[1].u.id === 'lim1', 'HUD Top-5 ranks affordable craft ahead of resource-short craft');

  // 16) Dual-audit regression suite: affordability-first alts, nextStep backtracking consistency,
  // partial resources, shared goal resources, resource-aware hurt guard, HUD hurt-last, multi-output surplus
  // A) Partial resource & NaN safety
  var rcPart = env.checkRecipeResources({ wood: 0, gold: 5000 }, { gold: 0, lumber: null });
  assert(rcPart.goldKnown && !rcPart.lumberKnown && !rcPart.affordable && rcPart.shortGold === 5000 && rcPart.shortWood === 0, 'Partial gold=0 lumber=null catches gold shortage');
  var rcNan = env.checkRecipeResources({ wood: 3, gold: 5000 }, { gold: NaN, lumber: 3 });
  assert(!rcNan.goldKnown && rcNan.lumberKnown && rcNan.affordable && rcNan.shortWood === 0, 'NaN gold ignored safely while lumber=3 works');

  // B) Affordable alternative beats cheaper-by-heuristic unaffordable alternative
  var altResRecs = new Map([
    ['T', [
      { target: 'T', qty: 1, wood: 0, gold: 5000, ingredients: [{ id: 'A', qty: 1 }] },
      { target: 'T', qty: 1, wood: 1, gold: 0, ingredients: [{ id: 'B', qty: 1 }] },
    ]],
  ]);
  var evAltPick = env.evaluateTargetCore('T', { A: 1, B: 1 }, altResRecs, env.makeLeafWeightEstimator(altResRecs), { gold: 0, lumber: 1 });
  assert(evAltPick.readyNow && evAltPick.directWood === 1 && evAltPick.directGold === 0, 'Picks affordable 1-wood alt over unaffordable 5000-gold alt');

  // C) Sibling backtracking preserves selected recipe in nextStep (never steals reserved X!)
  var btUnits = {
    X: { id: 'X', name: 'X', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    Y: { id: 'Y', name: 'Y', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    A: { id: 'A', name: 'A', tier: 'rare', armor: 0, slow: 0, stun: false, utility: false },
    G: { id: 'G', name: 'G', tier: 'legend', armor: 0, slow: 0, stun: false, utility: false },
  };
  var btRecs = new Map([
    ['A', [
      { target: 'A', qty: 1, wood: 0, gold: 0, ingredients: [{ id: 'X', qty: 1 }] },
      { target: 'A', qty: 1, wood: 2, gold: 0, ingredients: [{ id: 'Y', qty: 1 }] },
    ]],
    ['G', [{ target: 'G', qty: 1, wood: 0, gold: 0, ingredients: [{ id: 'A', qty: 1 }, { id: 'X', qty: 1 }] }]],
  ]);
  var btPlan = env.evaluatePlan(['G'], { X: 1, Y: 1 }, {
    units: btUnits,
    recipesByTarget: btRecs,
    bannedSet: new Set(),
    tierRank: function(t){ return rankMap[t] || 0; },
    estimateWeight: env.makeLeafWeightEstimator(btRecs),
    commonIds: ['X', 'Y'],
    resources: { gold: 0, lumber: 1 },
  });
  assert(btPlan.goals[0].nextStep && btPlan.goals[0].nextStep.id === 'A', 'nextStep is A');
  assert(!btPlan.goals[0].nextStep.readyNow && btPlan.goals[0].nextStep.resCheck.shortWood === 1, 'nextStep uses selected alt-2 (wood:2, short 1) instead of stealing reserved X');

  // D) Shared resource exhaustion across two pinned goals + resource-only craft impact guard
  var sgUnits = {
    b1: { id: 'b1', name: 'B1', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    b2: { id: 'b2', name: 'B2', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    b3: { id: 'b3', name: 'B3', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    g1: { id: 'g1', name: 'G1', tier: 'legend', armor: 0, slow: 0, stun: false, utility: false },
    g2: { id: 'g2', name: 'G2', tier: 'legend', armor: 0, slow: 0, stun: false, utility: false },
    u3: { id: 'u3', name: 'Other', tier: 'legend', armor: 0, slow: 0, stun: false, utility: false },
  };
  var sgRecs = new Map([
    ['g1', [{ target: 'g1', qty: 1, wood: 3, gold: 0, ingredients: [{ id: 'b1', qty: 1 }] }]],
    ['g2', [{ target: 'g2', qty: 1, wood: 3, gold: 0, ingredients: [{ id: 'b2', qty: 1 }] }]],
    ['u3', [{ target: 'u3', qty: 1, wood: 3, gold: 0, ingredients: [{ id: 'b3', qty: 1 }] }]],
  ]);
  var sgCtx = {
    units: sgUnits,
    recipesByTarget: sgRecs,
    bannedSet: new Set(),
    tierRank: function(t){ return rankMap[t] || 0; },
    estimateWeight: env.makeLeafWeightEstimator(sgRecs),
    commonIds: ['b1', 'b2', 'b3'],
    resources: { gold: 0, lumber: 3 },
  };
  var sgPlan = env.evaluatePlan(['g1', 'g2'], { b1: 1, b2: 1, b3: 1 }, sgCtx);
  assert(sgPlan.goals[0].readyNow && !sgPlan.goals[1].readyNow, 'Two 3-wood goals with 3 lumber: only Goal #1 is readyNow');
  assertEq(sgPlan.goals[1].resCheck.shortWood, 3, 'Goal #2 sees 0 remaining lumber after Goal #1 reservation');

  var sgSinglePlan = env.evaluatePlan(['g1'], { b1: 1, b3: 1 }, sgCtx);
  var resHurt = env.evaluateCraftImpact('u3', sgRecs.get('u3')[0], { b1: 1, b3: 1 }, sgSinglePlan, sgCtx);
  assert(resHurt && resHurt.kind === 'hurt' && resHurt.reason === 'resource' && resHurt.hurtGoalId === 'g1', 'Unrelated craft spending Goal #1 lumber triggers resource-hurt warning');

  // E) HUD Top-5 MUST rank helpful-but-short goal ABOVE affordable-but-hurting craft
  var evGoalShort = env.evaluateTargetCore('g1', { b1: 1, b3: 1 }, sgRecs, sgCtx.estimateWeight, { gold: 0, lumber: 2 });
  var evHurtOk = env.evaluateTargetCore('u3', { b1: 1, b3: 1 }, sgRecs, sgCtx.estimateWeight, { gold: 0, lumber: 3 });
  var hudSafeOrder = env.rankHudTopCraftables(
    ['u3', 'g1'],
    sgUnits,
    new Map([['g1', evGoalShort], ['u3', evHurtOk]]),
    new Map([['g1', { kind: 'help', isGoal: true }], ['u3', { kind: 'hurt', reason: 'material', worstDeltaPct: -50 }]]),
    new Set(),
    function(t){ return rankMap[t] || 0; },
  );
  assert(hudSafeOrder[0].u.id === 'g1' && hudSafeOrder[1].u.id === 'u3', 'HUD Top-5 always sorts goal-hurting crafts last');

  // F) Multi-output surplus shared across two goals without false directReady on Goal #2
  var moUnits = {
    X: { id: 'X', name: 'X', tier: 'common', armor: 0, slow: 0, stun: false, utility: false },
    A: { id: 'A', name: 'A', tier: 'rare', armor: 0, slow: 0, stun: false, utility: false },
    G: { id: 'G', name: 'G', tier: 'legend', armor: 0, slow: 0, stun: false, utility: false },
    H: { id: 'H', name: 'H', tier: 'legend', armor: 0, slow: 0, stun: false, utility: false },
  };
  var moRecs = new Map([
    ['A', [{ target: 'A', qty: 2, wood: 1, gold: 0, ingredients: [{ id: 'X', qty: 1 }] }]],
    ['G', [{ target: 'G', qty: 1, wood: 0, gold: 0, ingredients: [{ id: 'A', qty: 1 }] }]],
    ['H', [{ target: 'H', qty: 1, wood: 0, gold: 0, ingredients: [{ id: 'A', qty: 1 }] }]],
  ]);
  var moPlan = env.evaluatePlan(['G', 'H'], { X: 1 }, {
    units: moUnits,
    recipesByTarget: moRecs,
    bannedSet: new Set(),
    tierRank: function(t){ return rankMap[t] || 0; },
    estimateWeight: env.makeLeafWeightEstimator(moRecs),
    commonIds: ['X'],
    resources: { gold: 0, lumber: 1 },
  });
  assertEq(moPlan.combinedNeedWood, 1, 'Multi-output 2x craft charges wood only once across G and H');
  assertEq(Object.keys(moPlan.combinedMissing).length, 0, 'Multi-output surplus satisfies H with 0 missing X');
  assert(!moPlan.goals[1].directReady && moPlan.goals[1].chainReady && moPlan.goals[1].chainAffordable, 'Goal H is chainAffordable via planned surplus, NOT falsely directReady');

  // G) Random-only goal preserves gold cost & chainReady vs chainAffordable distinction
  var randRecs = new Map([['R0', [{ target: 'R0', qty: 1, wood: 0, gold: 10000, ingredients: [] }]]]);
  var randPlan = env.evaluatePlan(['R0'], {}, {
    units: { R0: { id: 'R0', name: 'Rand', tier: 'mythic', armor: 0, slow: 0, stun: false, utility: false } },
    recipesByTarget: randRecs,
    bannedSet: new Set(),
    tierRank: function(t){ return rankMap[t] || 0; },
    estimateWeight: env.makeLeafWeightEstimator(randRecs),
    commonIds: [],
    resources: { gold: 4000, lumber: 0 },
  });
  assertEq(randPlan.goals[0].needGold, 10000, 'Random-only goal preserves gold cost');
  assertEq(randPlan.goals[0].totalResCheck.shortGold, 6000, 'Random-only goal computes exact gold deficit');

  var evChainShort = env.evaluateTargetCore('tr1', { b1: 1, b2: 1 }, resRecs, resEst, { gold: 0, lumber: 2 });
  assert(evChainShort.chainReady && !evChainShort.chainAffordable && !evChainShort.craftableNow, 'Chain-ready but wood-short is NOT craftableNow');

  return 'OK: 16 planner, HUD, coach, build-library, gold/lumber & 4-language I18N test suites passed';
}
EOF
