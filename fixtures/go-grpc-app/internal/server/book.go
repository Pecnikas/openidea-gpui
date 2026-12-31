package server

import (
	"context"

	libraryv1 "example.com/grpclibrary/gen/library/v1"
)

// GetBook returns one book.
func (s *Server) GetBook(ctx context.Context, req *libraryv1.GetBookRequest) (*libraryv1.Book, error) {
	title, err := s.store.Title(ctx, req.GetId())
	if err != nil {
		return nil, err
	}
	return &libraryv1.Book{Id: req.GetId(), Title: title}, nil
}
