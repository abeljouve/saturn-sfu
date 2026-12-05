# SPDX-License-Identifier: GPL-2.0-only

# The "kernel" partition holds an image bank of the vendor format, the
# "ubi" partition the root filesystem and its overlay.
REQUIRE_IMAGE_METADATA=1

platform_check_image() {
	case "$(board_name)" in
	freebox,f-mdonu05a)
		nand_do_platform_check "$(board_name)" "$1"
		return $?
		;;
	esac

	return 1
}

platform_do_upgrade() {
	case "$(board_name)" in
	freebox,f-mdonu05a)
		nand_do_upgrade "$1"
		;;
	*)
		default_do_upgrade "$1"
		;;
	esac
}
