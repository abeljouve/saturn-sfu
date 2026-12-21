# SPDX-License-Identifier: GPL-2.0-only

# The "kernel" partition holds the kernel the boot loader starts, the "ubi"
# partition the root file system ("rootfs" volume) and its overlay
# ("rootfs_data" volume). The "recovery" partition is left alone.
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
