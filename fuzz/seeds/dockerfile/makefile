A := $(shell ls)
.PHONY: all
all: a.o $(B:%.c=%.o) | dir
	@echo $@ \
	 x
ifeq ($(A),1)
include x.mk
else
define F
 x
endef
endif
%.o: %.c ; cc $<
