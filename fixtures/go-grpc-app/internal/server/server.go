// Package server serves the library over gRPC.
package server

import (
	"context"

	libraryv1 "example.com/grpclibrary/gen/library/v1"
)

//go:generate go run go.uber.org/mock/mockgen@v0.6.0 -source=server.go -destination=mocks/server.go -package=mocks

// Store keeps the books.
type Store interface {
	Title(ctx context.Context, id int64) (string, error)
}

// Server is the gRPC service.
type Server struct {
	libraryv1.UnimplementedLibraryServer

	store Store
}

// New returns a server of the books in store.
func New(store Store) *Server {
	return &Server{store: store}
}
