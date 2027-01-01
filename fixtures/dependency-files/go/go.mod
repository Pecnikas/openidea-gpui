module example.com/fixture/shop

go 1.22.0

toolchain go1.23.4

require (
	github.com/google/uuid v1.6.0
	github.com/spf13/cobra v1.8.1
	golang.org/x/exp v0.0.0-20240719175910-8a7402abbf56
)

require (
	github.com/docker/docker v27.3.1+incompatible // indirect
	github.com/spf13/pflag v1.0.5 // indirect
)

replace example.com/fixture/api => ./api

exclude github.com/spf13/cobra v1.8.0

retract [v1.0.0, v1.0.3] // Published by mistake.
