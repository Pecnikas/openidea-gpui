// Command dbmodels writes the go-jet code of the library database.
package main

import (
	"flag"
	"fmt"
	"log"

	"github.com/go-jet/jet/v2/generator/metadata"
	"github.com/go-jet/jet/v2/generator/postgres"
	"github.com/go-jet/jet/v2/generator/template"
	postgres2 "github.com/go-jet/jet/v2/postgres"
	_ "github.com/lib/pq"
)

func main() {
	dsn := flag.String("dsn", "", "database to read")
	schema := flag.String("schema", "public", "schema to read")
	dest := flag.String("dest", "", "folder to write to")
	flag.Parse()
	log.Printf("dsn: %s", *dsn)

	tagged := func(table metadata.Table) template.TableModel {
		return template.DefaultTableModel(table).UseField(func(column metadata.Column) template.TableModelField {
			tag := fmt.Sprintf(`db:"%s.%s"`, table.Name, column.Name)
			return template.DefaultTableModelField(column).UseTags(tag)
		})
	}
	code := template.Default(postgres2.Dialect).UseSchema(func(schema metadata.Schema) template.Schema {
		return template.DefaultSchema(schema).UseModel(template.DefaultModel().UseTable(tagged))
	})
	if err := postgres.GenerateDSN(*dsn, *schema, *dest, code); err != nil {
		log.Fatal(err)
	}
}
