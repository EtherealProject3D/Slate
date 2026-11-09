#!/usr/bin/env bash
set -euo pipefail
umask 077

legacy="$RUNNER_TEMP/valt-stage2"
fixture="$RUNNER_TEMP/slate-upgrade-fixture"
app_id=com.etherealproject3d.valt

install_apks() {
    local app="$1"
    adb install -r "$app/build/outputs/apk/debug/app-debug.apk"
    adb install -r "$app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk"
}

run_test() {
    adb shell am instrument -w -r -e slateUpgrade true -e class "$1" \
        "$app_id.test/androidx.test.runner.AndroidJUnitRunner" |
        tee "$RUNNER_TEMP/slate-instrumentation.txt"
    grep -Fq 'OK (1 test)' "$RUNNER_TEMP/slate-instrumentation.txt"
}

install_apks "$legacy/apps/android/app"
run_test 'com.etherealproject3d.valt.VaultUpgradeTest#prepareLegacyDeviceFactor'

# Stage 2's Android hard-link write is blocked. Create its encrypted files with
# the same core on the Linux host and seed them into the disposable installation.
adb shell -T run-as "$app_id" cat files/upgrade-fixture-factor > "$RUNNER_TEMP/upgrade-fixture-factor"
adb shell run-as "$app_id" rm files/upgrade-fixture-factor
"$legacy/target/debug/examples/legacy_vault_fixture" "$RUNNER_TEMP/upgrade-fixture-factor" "$fixture"
rm "$RUNNER_TEMP/upgrade-fixture-factor"
for path in "$fixture/vault.header" "$fixture"/*.vobj; do
    adb shell -T run-as "$app_id" tee "no_backup/vault/${path##*/}" < "$path" > /dev/null
done
adb shell -T run-as "$app_id" tee files/upgrade-fixture-recovery < "$fixture/recovery.key" > /dev/null
run_test 'com.etherealproject3d.valt.VaultUpgradeTest#unlockLegacyFixture'

install_apks apps/android/app
run_test 'com.etherealproject3d.slate.VaultUpgradeTest#recoverAfterUpgrade'
run_test 'com.etherealproject3d.slate.VaultIntegrationTest#nativeEncryptionKeystoreRecoveryAndLock'
run_test 'com.etherealproject3d.slate.VaultIntegrationTest#pinCreationAndPassphraseRecovery'
