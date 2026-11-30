# Public compile-only inputs for isolated image tests.
dd if=/dev/zero of="$pi2_test_dir/input" bs=32 count=1 2>/dev/null
export GABIX_WIFI_PMK_FILE="$pi2_test_dir/input" GABIX_WIFI_FIRMWARE="$pi2_test_dir/input"
export GABIX_PI_MANAGEMENT_KEY="$pi2_test_dir/input" GABIX_WIFI_SSID=build-test
export GABIX_PRIVATE_BUILD_DIR="$pi2_test_dir/private-build"
