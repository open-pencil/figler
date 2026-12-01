defmodule Figler.Codegen.Native.SchemaNames do
  @moduledoc """
  Builds the table that names each schema definition's fields and enum variants as the schema
  spells them, so a record written with the schema's own names, such as one the
  `open-pencil-fig` crate serializes, can be read back as a `KiwiRecord`.

  Rows are sorted by definition name, and each holds its names, sorted, with the field id or
  variant value each names.
  """

  alias KiwiCodec.Schema
  alias KiwiCodec.Schema.Enum, as: SchemaEnum
  alias RustQ.Rust.AST.Builder, as: A
  alias RustQ.Rust.AST.TypeBuilder, as: T

  @spec items(Schema.t()) :: [term()]
  def items(%Schema{definitions: definitions}) do
    rows =
      definitions
      |> Enum.sort_by(& &1.name)
      |> Enum.map(&A.tuple([A.lit(&1.name), row(&1)]))

    name = T.tuple([T.ref(T.path(:str)), T.path(:u32)])
    type = T.ref(T.slice(T.tuple([T.ref(T.path(:str)), T.ref(T.slice(name))])))

    [A.static(:KIWI_SCHEMA_NAMES, type, A.slice(rows))]
  end

  defp row(definition) do
    definition
    |> entries()
    |> Enum.sort()
    |> Enum.map(fn {name, value} -> A.tuple([A.lit(name), A.lit(value)]) end)
    |> A.slice()
  end

  defp entries(%SchemaEnum{variants: variants}), do: Enum.map(variants, &{&1.name, &1.value})
  defp entries(%{fields: fields}), do: Enum.map(fields, &{&1.name, &1.id})
end
