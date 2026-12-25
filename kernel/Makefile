# SPDX-License-Identifier: GPL-2.0 OR MIT
# Wrapper around the kernel build system, which itself reads ./Kbuild.
# DKMS sets KERNELRELEASE, so the two cannot share a file by testing for it.

KVER ?= $(shell uname -r)
KDIR ?= /lib/modules/$(KVER)/build

# A module must be built with the same compiler family as its kernel.
ifneq ($(shell grep -s '^CONFIG_CC_IS_CLANG=y' $(KDIR)/include/config/auto.conf),)
KBUILD_FLAGS := LLVM=1
endif

all: modules

modules clean:
	$(MAKE) -C $(KDIR) M=$(CURDIR) $(KBUILD_FLAGS) $@

.PHONY: all modules clean
