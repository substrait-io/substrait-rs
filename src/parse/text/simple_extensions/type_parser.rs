// SPDX-License-Identifier: Apache-2.0

//! Parse type strings with the generated Substrait ANTLR parser and convert
//! its parse tree directly into [`Type`], validating built-in parameters while
//! retaining variables and derivations without evaluation.

use std::cell::RefCell;
use std::rc::Rc;

use antlr4rust::common_token_stream::CommonTokenStream;
use antlr4rust::error_listener::ErrorListener;
use antlr4rust::errors::ANTLRError;
use antlr4rust::parser::Parser;
use antlr4rust::parser_rule_context::ParserRuleContext;
use antlr4rust::recognizer::Recognizer;
use antlr4rust::token::Token;
use antlr4rust::token_factory::TokenFactory;
use antlr4rust::tree::TerminalNode;
use antlr4rust::{InputStream, TidExt};
use substrait_antlr::substrait_type::substraittypeparser::{self as tokens, *};
use substrait_antlr::substrait_type::{SubstraitTypeLexer, SubstraitTypeParser};

use super::boolean_expr::{BooleanExpr, ComparisonOp};
use super::return_type::{Assignment, AssignmentValue, ReturnType};
use super::types::{
    BinaryOp, CustomType, ExtensionTypeError, IntegerParameter, NumericFunction, Type, TypeKind,
    TypeParameter, primitive_builtin,
};

/// Syntax and expression-kind errors reported by the type parser.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum TypeParseError {
    /// Type variation syntax is not supported.
    #[error("Type variation syntax is not supported: {0}")]
    UnsupportedVariation(String),
    /// The expression uses a derivation not yet supported.
    #[error("numeric expressions are not supported yet: {0}")]
    UnsupportedNumericExpression(String),
    /// The grammar accepts this construct, but the type model does not support it.
    #[error("{construct} types are not supported yet: {type_string}")]
    UnsupportedSyntax {
        /// The unsupported construct.
        construct: &'static str,
        /// The original type declaration.
        type_string: String,
    },
    /// An integer expression appeared in a type position.
    #[error("expected a type, found numeric expression {0}")]
    ExpectedType(String),
    /// A non-integer expression appeared in an integer position.
    #[error("expected an integer expression: {0}")]
    ExpectedInteger(String),
    /// A non-boolean expression appeared in a condition.
    #[error("expected a boolean expression: {0}")]
    ExpectedBoolean(String),
    /// An integer literal exceeds the supported range.
    #[error("integer literal does not fit in an i64: {0}")]
    InvalidInteger(String),
    /// The input does not match the grammar.
    #[error("syntax error at column {column}: {message}")]
    Syntax {
        /// The column reported by the lexer or parser.
        column: usize,
        /// The lexer or parser diagnostic.
        message: String,
    },
}

/// Parse one complete type, rejecting any tokens left after it.
/// For example, `list<i32>` succeeds, but `list<i32> i64` does not.
pub(super) fn parse(source: &str) -> Result<Type, ExtensionTypeError> {
    let tree = parse_tree(source)?;
    let expr = tree.expr().expect("startRule is `expr EOF`");
    TreeConverter { source }.expr_as_type(&expr)
}

#[cfg(test)]
pub(super) fn parse_integer_parameter(source: &str) -> Result<IntegerParameter, TypeParseError> {
    let tree = parse_tree(source)?;
    TreeConverter { source }.integer_expr(&tree.expr().expect("startRule has an expression"))
}

/// Parse ordered assignments followed by a final type, or a plain type.
pub(super) fn parse_return_type(source: &str) -> Result<ReturnType, ExtensionTypeError> {
    let source = source.trim_end();
    let tree = parse_tree(source)?;
    let expr = tree.expr().expect("startRule has an expression");
    let converter = TreeConverter { source };
    match expr.as_ref() {
        ExprContextAll::MultilineDefinitionContext(program) => {
            let values = program.expr_all();
            let assignments = values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    let name = converter
                        .terminal_text(&program.Identifier(index).expect("assignment has a name"));
                    converter.integer_name(name)?;
                    Ok(Assignment {
                        name: name.to_string(),
                        value: converter.assignment_value(value)?,
                    })
                })
                .collect::<Result<_, TypeParseError>>()?;
            let return_type = converter.type_def(
                program
                    .finalType
                    .as_ref()
                    .expect("derivation has a final type"),
            )?;
            Ok(ReturnType::Derivation {
                assignments,
                return_type,
            })
        }
        _ => converter.expr_as_type(&expr).map(ReturnType::Type),
    }
}

/// Run the generated parser on `source`, returning its `startRule` tree.
///
/// The tree is only returned when neither the lexer nor the parser reported
/// an error, so [`TreeConverter`] can rely on it matching the grammar.
fn parse_tree(source: &str) -> Result<Rc<StartRuleContextAll<'_>>, TypeParseError> {
    // The type grammar has no variation syntax.
    if source.contains(['[', ']']) {
        return Err(TypeParseError::UnsupportedVariation(source.to_string()));
    }

    // ANTLR's default listeners print errors to stderr, then recover and still
    // return a tree. Replace them with one that records the first error, which
    // is the only way to tell that the input was invalid.
    let first_error = FirstSyntaxError::default();

    let mut lexer = SubstraitTypeLexer::new(InputStream::new(source));
    lexer.remove_error_listeners();
    lexer.add_error_listener(Box::new(first_error.clone()));

    let mut parser = SubstraitTypeParser::new(CommonTokenStream::new(lexer));
    parser.remove_error_listeners();
    parser.add_error_listener(Box::new(first_error.clone()));

    let tree = parser.startRule();
    if let Some(error) = first_error.0.take() {
        return Err(error);
    }
    tree.map_err(|error| TypeParseError::Syntax {
        column: 0,
        message: error.to_string(),
    })
}

/// Keeps the first syntax error reported by the lexer or parser.
///
/// ANTLR reports errors to listeners and then recovers, so `startRule` can
/// return a tree even for invalid input. The lexer and parser each own a
/// boxed listener, so the error is shared back to [`parse_tree`] through an
/// `Rc`.
#[derive(Clone, Default)]
struct FirstSyntaxError(Rc<RefCell<Option<TypeParseError>>>);

// The signature is fixed by `antlr4rust`'s `ErrorListener` trait. Only
// `column` and `message` are used.
impl<'input, T: Recognizer<'input>> ErrorListener<'input, T> for FirstSyntaxError {
    fn syntax_error(
        &self,
        _recognizer: &T,
        _offending_symbol: Option<&<T::TF as TokenFactory<'input>>::Inner>,
        _line: isize,
        column: isize,
        message: &str,
        _error: Option<&ANTLRError>,
    ) {
        self.0
            .borrow_mut()
            .get_or_insert_with(|| TypeParseError::Syntax {
                column: column as usize,
                message: message.to_string(),
            });
    }
}

/// Converts the parse tree directly into owned declaration types.
///
/// The `expect`s on child accessors rely on the tree matching the grammar,
/// which [`parse_tree`] guarantees.
struct TreeConverter<'a> {
    source: &'a str,
}

impl<'a> TreeConverter<'a> {
    /// Convert an expression in a type position, without evaluating derivations.
    fn expr_as_type(&self, expr: &ExprContextAll<'a>) -> Result<Type, ExtensionTypeError> {
        match expr {
            ExprContextAll::TypeLiteralContext(literal) => {
                self.type_def(&literal.typeDef().expect("#TypeLiteral is a typeDef"))
            }
            ExprContextAll::ParameterNameContext(name) => {
                let nullable = name.QMark().is_some();
                let name = self.terminal_text(&name.Identifier().expect("parameter has a name"));
                let kind = primitive_builtin(&name.to_ascii_lowercase()).ok_or_else(|| {
                    ExtensionTypeError::UnknownTypeName {
                        name: name.to_string(),
                    }
                })?;
                Ok(Type::new(kind, nullable))
            }
            ExprContextAll::ParenExpressionContext(grouped) => {
                self.expr_as_type(&grouped.expr().expect("parentheses contain an expression"))
            }
            ExprContextAll::TernaryContext(_) if self.is_type_expression(expr)? => {
                Err(TypeParseError::UnsupportedNumericExpression(self.source.to_string()).into())
            }
            _ => {
                let value = self.integer_expr(expr)?;
                Err(TypeParseError::ExpectedType(value.to_string()).into())
            }
        }
    }

    fn type_argument(
        &self,
        type_name: &str,
        index: usize,
        expr: &ExprContextAll<'a>,
    ) -> Result<Type, ExtensionTypeError> {
        self.expr_as_type(expr).map_err(|error| match error {
            ExtensionTypeError::ParseType(TypeParseError::ExpectedType(_)) => {
                ExtensionTypeError::InvalidParameterKind {
                    type_name: type_name.to_string(),
                    index,
                    expected: "a type",
                }
            }
            error => error,
        })
    }

    fn extension_parameter(
        &self,
        expr: &ExprContextAll<'a>,
    ) -> Result<TypeParameter, ExtensionTypeError> {
        match expr {
            ExprContextAll::ParameterNameContext(name) if name.QMark().is_none() => {
                let name = self.terminal_text(&name.Identifier().expect("parameter has a name"));
                if let Some(kind) = primitive_builtin(&name.to_ascii_lowercase()) {
                    Ok(TypeParameter::Type(Type::new(kind, false)))
                } else {
                    CustomType::validate_name(name)?;
                    Ok(TypeParameter::Name(name.to_string()))
                }
            }
            ExprContextAll::TypeLiteralContext(_) | ExprContextAll::ParameterNameContext(_) => {
                self.expr_as_type(expr).map(TypeParameter::Type)
            }
            ExprContextAll::ParenExpressionContext(grouped) => self
                .extension_parameter(&grouped.expr().expect("parentheses contain an expression")),
            _ => Ok(TypeParameter::Integer(self.integer_expr(expr)?)),
        }
    }

    fn is_type_expression(&self, expr: &ExprContextAll<'a>) -> Result<bool, TypeParseError> {
        match expr {
            ExprContextAll::TypeLiteralContext(_) => Ok(true),
            ExprContextAll::ParameterNameContext(name) => Ok(name.QMark().is_some()),
            ExprContextAll::ParenExpressionContext(grouped) => {
                self.is_type_expression(&grouped.expr().expect("parentheses contain an expression"))
            }
            ExprContextAll::TernaryContext(conditional) => {
                self.boolean_expr(
                    conditional
                        .ifExpr
                        .as_ref()
                        .expect("conditional has a condition"),
                )?;
                let then_is_type = self.is_type_expression(
                    conditional
                        .thenExpr
                        .as_ref()
                        .expect("conditional has a true branch"),
                )?;
                let else_is_type = self.is_type_expression(
                    conditional
                        .elseExpr
                        .as_ref()
                        .expect("conditional has a false branch"),
                )?;
                Ok(then_is_type && else_is_type)
            }
            _ => Ok(false),
        }
    }

    fn assignment_value(
        &self,
        expr: &ExprContextAll<'a>,
    ) -> Result<AssignmentValue, TypeParseError> {
        match expr {
            ExprContextAll::ParenExpressionContext(grouped) => {
                self.assignment_value(&grouped.expr().expect("parentheses contain an expression"))
            }
            ExprContextAll::TypeLiteralContext(_)
            | ExprContextAll::ComparisonContext(_)
            | ExprContextAll::EqualityContext(_)
            | ExprContextAll::AndContext(_)
            | ExprContextAll::OrContext(_)
            | ExprContextAll::NotExprContext(_) => Err(
                TypeParseError::UnsupportedNumericExpression(self.source.to_string()),
            ),
            ExprContextAll::ParameterNameContext(name) if name.QMark().is_some() => Err(
                TypeParseError::UnsupportedNumericExpression(self.source.to_string()),
            ),
            ExprContextAll::TernaryContext(_) if self.is_type_expression(expr)? => Err(
                TypeParseError::UnsupportedNumericExpression(self.source.to_string()),
            ),
            _ => self.integer_expr(expr).map(AssignmentValue::Integer),
        }
    }

    /// Convert a numeric expression without binding names or evaluating operators.
    fn integer_expr(&self, expr: &ExprContextAll<'a>) -> Result<IntegerParameter, TypeParseError> {
        match expr {
            ExprContextAll::LiteralNumberContext(number) => {
                self.integer_value(&number.Number().expect("number literal has a number"))
            }
            ExprContextAll::ParameterNameContext(name) if name.QMark().is_none() => self
                .integer_name(
                    self.terminal_text(&name.Identifier().expect("parameter has a name")),
                ),
            ExprContextAll::ParenExpressionContext(grouped) => {
                self.integer_expr(&grouped.expr().expect("parentheses contain an expression"))
            }
            ExprContextAll::AddSubContext(binary) => self.binary_expr(
                match binary
                    .op
                    .as_ref()
                    .expect("binary expression has an operator")
                    .get_token_type()
                {
                    tokens::SubstraitType_Plus => BinaryOp::Add,
                    tokens::SubstraitType_Minus => BinaryOp::Subtract,
                    _ => unreachable!("AddSub contains only + or -"),
                },
                binary
                    .left
                    .as_ref()
                    .expect("binary expression has a left operand"),
                binary
                    .right
                    .as_ref()
                    .expect("binary expression has a right operand"),
            ),
            ExprContextAll::MulDivContext(binary) => self.binary_expr(
                match binary
                    .op
                    .as_ref()
                    .expect("binary expression has an operator")
                    .get_token_type()
                {
                    tokens::SubstraitType_Asterisk => BinaryOp::Multiply,
                    tokens::SubstraitType_ForwardSlash => BinaryOp::Divide,
                    _ => unreachable!("MulDiv contains only * or /"),
                },
                binary
                    .left
                    .as_ref()
                    .expect("binary expression has a left operand"),
                binary
                    .right
                    .as_ref()
                    .expect("binary expression has a right operand"),
            ),
            ExprContextAll::ComparisonContext(_) => {
                Err(TypeParseError::ExpectedInteger(self.source.to_string()))
            }
            ExprContextAll::TernaryContext(conditional) => Ok(IntegerParameter::Conditional {
                condition: Box::new(
                    self.boolean_expr(
                        conditional
                            .ifExpr
                            .as_ref()
                            .expect("conditional has a condition"),
                    )?,
                ),
                then_value: Box::new(
                    self.integer_expr(
                        conditional
                            .thenExpr
                            .as_ref()
                            .expect("conditional has a true branch"),
                    )?,
                ),
                else_value: Box::new(
                    self.integer_expr(
                        conditional
                            .elseExpr
                            .as_ref()
                            .expect("conditional has a false branch"),
                    )?,
                ),
            }),
            ExprContextAll::FunctionCallContext(call) => {
                let name = self.terminal_text(&call.Identifier().expect("call has a name"));
                let function = match name.to_ascii_lowercase().as_str() {
                    "min" => NumericFunction::Min,
                    "max" => NumericFunction::Max,
                    "integer_parameter" => NumericFunction::IntegerParameter,
                    _ => {
                        return Err(TypeParseError::UnsupportedNumericExpression(
                            self.source.to_string(),
                        ));
                    }
                };
                let arguments = call
                    .expr_all()
                    .iter()
                    .map(|expr| self.integer_expr(expr))
                    .collect::<Result<_, _>>()?;
                Ok(IntegerParameter::Call {
                    function,
                    arguments,
                })
            }
            ExprContextAll::TypeLiteralContext(_) | ExprContextAll::ParameterNameContext(_) => {
                Err(TypeParseError::ExpectedInteger(self.source.to_string()))
            }
            _ => Err(TypeParseError::UnsupportedNumericExpression(
                self.source.to_string(),
            )),
        }
    }

    fn boolean_expr(&self, expr: &ExprContextAll<'a>) -> Result<BooleanExpr, TypeParseError> {
        match expr {
            ExprContextAll::ParenExpressionContext(grouped) => {
                self.boolean_expr(&grouped.expr().expect("parentheses contain an expression"))
            }
            ExprContextAll::ComparisonContext(binary) => {
                let operator = binary.op.as_ref().expect("comparison has an operator");
                if operator.get_token_type() != SubstraitType_Gt {
                    return Err(TypeParseError::UnsupportedNumericExpression(
                        self.source.to_string(),
                    ));
                }
                Ok(BooleanExpr::Compare {
                    op: ComparisonOp::Greater,
                    left: Box::new(self.integer_expr(
                        binary.left.as_ref().expect("comparison has a left operand"),
                    )?),
                    right: Box::new(
                        self.integer_expr(
                            binary
                                .right
                                .as_ref()
                                .expect("comparison has a right operand"),
                        )?,
                    ),
                })
            }
            ExprContextAll::LiteralNumberContext(_)
            | ExprContextAll::TypeLiteralContext(_)
            | ExprContextAll::ParameterNameContext(_)
            | ExprContextAll::AddSubContext(_)
            | ExprContextAll::MulDivContext(_) => {
                Err(TypeParseError::ExpectedBoolean(self.source.to_string()))
            }
            _ => Err(TypeParseError::UnsupportedNumericExpression(
                self.source.to_string(),
            )),
        }
    }

    fn binary_expr(
        &self,
        op: BinaryOp,
        left: &ExprContextAll<'a>,
        right: &ExprContextAll<'a>,
    ) -> Result<IntegerParameter, TypeParseError> {
        Ok(IntegerParameter::BinaryExpression {
            op,
            left: Box::new(self.integer_expr(left)?),
            right: Box::new(self.integer_expr(right)?),
        })
    }

    fn integer_name(&self, name: &str) -> Result<IntegerParameter, TypeParseError> {
        if TypeKind::is_name(name) {
            return Err(TypeParseError::ExpectedInteger(self.source.to_string()));
        }
        CustomType::validate_name(name)
            .map_err(|_| TypeParseError::ExpectedInteger(self.source.to_string()))?;
        Ok(IntegerParameter::Variable(name.to_string()))
    }

    /// Convert a type definition directly into the corresponding type kind.
    fn type_def(&self, definition: &TypeDefContextAll<'a>) -> Result<Type, ExtensionTypeError> {
        if let Some(scalar) = definition.scalarType() {
            let name = self.token_text(&*scalar.start());
            let kind = primitive_builtin(&name.to_ascii_lowercase())
                .expect("scalarType is a built-in type");
            return Ok(Type::new(kind, definition.QMark().is_some()));
        }
        if let Some(any) = definition.anyType() {
            let kind = match any.AnyVar() {
                Some(variable) => TypeKind::Variable {
                    id: self.terminal_text(&variable)[3..]
                        .parse()
                        .expect("AnyVar ends in a digit"),
                },
                None => TypeKind::Any,
            };
            return Ok(Type::new(kind, any.QMark().is_some()));
        }
        self.parameterized_type(
            &definition
                .parameterizedType()
                .expect("typeDef is a scalarType, parameterizedType or anyType"),
        )
    }

    fn parameterized_type(
        &self,
        parameterized: &ParameterizedTypeContextAll<'a>,
    ) -> Result<Type, ExtensionTypeError> {
        use ParameterizedTypeContextAll as P;

        let nullable = has_question_mark(parameterized);
        let name = self.token_text(&*parameterized.start());
        let kind = match parameterized {
            P::FixedCharContext(_) => TypeKind::FixedChar {
                length: self.numeric_argument(parameterized, 0, None)?,
            },
            P::VarCharContext(_) => TypeKind::VarChar {
                length: self.numeric_argument(parameterized, 0, None)?,
            },
            P::FixedBinaryContext(_) => TypeKind::FixedBinary {
                length: self.numeric_argument(parameterized, 0, None)?,
            },
            P::DecimalContext(_) => {
                let precision = self.numeric_argument(parameterized, 0, Some(1..=38))?;
                let max_scale = match precision {
                    IntegerParameter::Literal(value) => value as i32,
                    _ => 38,
                };
                let scale = self.numeric_argument(parameterized, 1, Some(0..=max_scale))?;
                TypeKind::Decimal { precision, scale }
            }
            P::PrecisionTimeContext(_) => TypeKind::PrecisionTime {
                precision: self.numeric_argument(parameterized, 0, Some(0..=12))?,
            },
            P::PrecisionTimestampContext(_) => TypeKind::PrecisionTimestamp {
                precision: self.numeric_argument(parameterized, 0, Some(0..=12))?,
            },
            P::PrecisionTimestampTZContext(_) => TypeKind::PrecisionTimestampTz {
                precision: self.numeric_argument(parameterized, 0, Some(0..=12))?,
            },
            P::PrecisionIntervalDayContext(_) => TypeKind::IntervalDay {
                precision: self.numeric_argument(parameterized, 0, Some(0..=9))?,
            },
            P::PrecisionIntervalCompoundContext(_) => TypeKind::IntervalCompound {
                precision: self.numeric_argument(parameterized, 0, None)?,
            },
            P::ListContext(ctx) => TypeKind::List(Box::new(self.type_argument(
                name,
                0,
                &ctx.expr().expect("list has an element type"),
            )?)),
            P::MapContext(ctx) => TypeKind::Map {
                key: Box::new(self.type_argument(name, 0, &ctx.expr(0).expect("map has a key"))?),
                value: Box::new(self.type_argument(
                    name,
                    1,
                    &ctx.expr(1).expect("map has a value"),
                )?),
            },
            P::StructContext(_) => TypeKind::Struct(self.child_types(parameterized, name)?),
            P::FuncContext(ctx) => TypeKind::Func {
                parameters: self
                    .child_types(&**ctx.params.as_ref().expect("func has parameters"), "func")?,
                return_type: Box::new(
                    self.expr_as_type(ctx.returnType.as_ref().expect("func has a return type"))?,
                ),
            },
            P::UserDefinedContext(ctx) => {
                if ctx.dependencyAlias.is_some() {
                    return Err(TypeParseError::UnsupportedSyntax {
                        construct: "dependency-qualified user-defined",
                        type_string: self.source.to_string(),
                    }
                    .into());
                }
                let name =
                    self.terminal_text(&ctx.Identifier(0).expect("user-defined type has a name"));
                let parameters = parameterized
                    .get_children()
                    .filter_map(|child| {
                        child
                            .downcast_ref::<ExprContextAll<'a>>()
                            .map(|expr| self.extension_parameter(expr))
                    })
                    .collect::<Result<_, _>>()?;
                TypeKind::Extension {
                    name: name.to_string(),
                    parameters,
                }
            }
            P::NStructContext(_) => {
                return Err(TypeParseError::UnsupportedSyntax {
                    construct: "named struct",
                    type_string: self.source.to_string(),
                }
                .into());
            }
            P::Error(_) => unreachable!("parse_tree rejects trees with errors"),
        };
        Ok(Type::new(kind, nullable))
    }

    fn child_types(
        &self,
        node: &(dyn SubstraitTypeParserContext<'a> + 'a),
        type_name: &str,
    ) -> Result<Vec<Type>, ExtensionTypeError> {
        let mut parameters = Vec::new();
        for child in node.get_children() {
            if let Some(expr) = child.downcast_ref::<ExprContextAll<'a>>() {
                parameters.push(self.type_argument(type_name, parameters.len(), expr)?);
            }
        }
        Ok(parameters)
    }

    /// Convert and validate a numeric argument. Symbolic expressions remain unevaluated.
    fn numeric_argument(
        &self,
        node: &(dyn SubstraitTypeParserContext<'a> + 'a),
        index: usize,
        range: Option<std::ops::RangeInclusive<i32>>,
    ) -> Result<IntegerParameter, ExtensionTypeError> {
        let child = node
            .get_children()
            .filter(|child| {
                child
                    .as_ref()
                    .downcast_ref::<NumericParameterContextAll<'a>>()
                    .is_some()
            })
            .nth(index)
            .expect("grammar fixes numeric parameter counts");
        let value = match child
            .downcast_ref::<NumericParameterContextAll<'a>>()
            .unwrap()
        {
            NumericParameterContextAll::NumericLiteralContext(literal) => {
                self.integer_value(&literal.Number().expect("numeric literal has a number"))?
            }
            NumericParameterContextAll::NumericParameterNameContext(name) => self.integer_name(
                self.terminal_text(&name.Identifier().expect("numeric parameter has a name")),
            )?,
            NumericParameterContextAll::NumericExpressionContext(expression) => {
                self.integer_expr(&expression.expr().expect("numeric expression has an expr"))?
            }
            NumericParameterContextAll::Error(_) => {
                unreachable!("parse_tree rejects trees with errors")
            }
        };
        if let IntegerParameter::Literal(literal) = value {
            let type_name = self.token_text(&*node.start()).to_string();
            let integer =
                i32::try_from(literal).map_err(|_| ExtensionTypeError::InvalidParameterValue {
                    type_name: type_name.clone(),
                    index,
                    value: literal,
                    expected: "an i32",
                })?;
            if let Some(range) = range
                && !range.contains(&integer)
            {
                return Err(ExtensionTypeError::InvalidParameterRange {
                    type_name,
                    index,
                    value: literal,
                    expected: range,
                });
            }
        }
        Ok(value)
    }

    fn integer_value(
        &self,
        number: &TerminalNode<'a, SubstraitTypeParserContextType>,
    ) -> Result<IntegerParameter, TypeParseError> {
        let text = self.terminal_text(number);
        text.parse()
            .map(IntegerParameter::Literal)
            .map_err(|_| TypeParseError::InvalidInteger(text.to_string()))
    }

    /// The source text of a single token.
    fn token_text(&self, token: &impl Token) -> &'a str {
        &self.source[token.get_start() as usize..=token.get_stop() as usize]
    }

    fn terminal_text(&self, node: &TerminalNode<'a, SubstraitTypeParserContextType>) -> &'a str {
        self.token_text(&*node.symbol)
    }
}

/// Whether `node` has a `?` among its direct children, marking it nullable.
/// A `?` inside a nested parameter belongs to that parameter instead.
fn has_question_mark<'a>(node: &(dyn SubstraitTypeParserContext<'a> + 'a)) -> bool {
    node.get_children().any(|child| {
        child
            .downcast_ref::<TerminalNode<'a, SubstraitTypeParserContextType>>()
            .is_some_and(|token| token.symbol.get_token_type() == SubstraitType_QMark)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_valued_return_conditionals_are_unsupported() {
        for source in [
            "1 > 0 ? i32 : i64",
            "(1 > 0 ? i32 : i64)",
            "1 > 0 ? (1 > 0 ? i32 : i64) : i64",
            "1 > 0 ? i32 : (1 > 0 ? i32 : i64)",
        ] {
            assert!(
                matches!(
                    parse_return_type(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::UnsupportedNumericExpression(_)
                    ))
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn types_in_integer_positions_are_still_errors() {
        for source in [
            "varchar<i32>",
            "varchar<1 > 0 ? i32 : i64>",
            "1 > 0 ? i32 : 2",
            "T = 1 > 0 ? i32 : 2\nlist<T>",
            "varchar<1 > 0 ? (1 > 0 ? i32 : i64) : i64>",
        ] {
            assert!(
                matches!(
                    parse_return_type(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::ExpectedInteger(_)
                    ))
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn non_integer_assignments_are_unsupported() {
        for source in [
            "T = i32\nlist<T>",
            "T = point?\nlist<T>",
            "T = (point?)\nlist<T>",
            "T = 1 > 0 ? i32 : i64\nlist<T>",
            "T = (1 > 0 ? i32 : i64)\nlist<T>",
            "T = 1 > 0 ? (1 > 0 ? i32 : i64) : i64\nlist<T>",
            "is_wide = P > 18\ndecimal<18, 0>",
        ] {
            assert!(
                matches!(
                    parse_return_type(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::UnsupportedNumericExpression(_)
                    ))
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn nullable_names_in_numeric_positions_are_errors() {
        for source in ["varchar<P?>", "P = point? + 1\nvarchar<P>"] {
            assert!(
                matches!(
                    parse_return_type(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::ExpectedInteger(_)
                    ))
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn simple_types_and_nullability() {
        for (source, kind, nullable) in [
            ("i32", TypeKind::I32, false),
            ("i32?", TypeKind::I32, true),
            ("date", TypeKind::Date, false),
            ("interval_year?", TypeKind::IntervalYear, true),
            ("uuid", TypeKind::Uuid, false),
            ("any", TypeKind::Any, false),
        ] {
            assert_eq!(
                parse(source).unwrap(),
                Type::new(kind, nullable),
                "{source}"
            );
        }
    }

    #[test]
    fn nested_extension_parameters_preserve_nullability() {
        assert_eq!(
            parse("u!geo?<i32?, u!point<i32, i32>>").unwrap(),
            Type::extension_with_params(
                "geo".into(),
                vec![
                    TypeParameter::Type(Type::new(TypeKind::I32, true)),
                    TypeParameter::Type(Type::extension_with_params(
                        "point".into(),
                        vec![
                            TypeParameter::Type(Type::new(TypeKind::I32, false)),
                            TypeParameter::Type(Type::new(TypeKind::I32, false)),
                        ],
                        false,
                    )),
                ],
                true,
            ),
        );
        assert_eq!(
            parse("Map?<i32, string>").unwrap(),
            Type::map(
                Type::new(TypeKind::I32, false),
                Type::new(TypeKind::String, false),
                true
            ),
        );
    }

    #[test]
    fn extension_reference_visitation_preserves_names_and_order() {
        for (source, expected) in [
            ("DECIMAL<10,2>", vec![]),
            ("List<string>", vec![]),
            ("u!custom<i32>", vec!["custom"]),
            ("u!Geo<string>", vec!["Geo"]),
            ("func<(u!point, any1) -> u!edge?>", vec!["point", "edge"]),
            (
                "map<u!key, list<u!box<u!value>>>",
                vec!["key", "box", "value"],
            ),
        ] {
            let mut references = Vec::new();
            parse(source)
                .unwrap()
                .visit_references(&mut |name| references.push(name.to_string()));
            assert_eq!(references, expected, "{source}");
        }
    }

    #[test]
    fn function_types_preserve_parameters_return_type_and_nullability() {
        for (source, parameters, return_type, nullable) in [
            (
                "func<i32 -> i64>",
                vec![Type::new(TypeKind::I32, false)],
                Type::new(TypeKind::I64, false),
                false,
            ),
            (
                "FUNC?<any1 -> any2>",
                vec![Type::new(TypeKind::Variable { id: 1 }, false)],
                Type::new(TypeKind::Variable { id: 2 }, false),
                true,
            ),
            (
                "func<(i32, list<any1>) -> i64?>",
                vec![
                    Type::new(TypeKind::I32, false),
                    Type::list(Type::new(TypeKind::Variable { id: 1 }, false), false),
                ],
                Type::new(TypeKind::I64, true),
                false,
            ),
            (
                "func<i32 -> func<i64 -> i64>>",
                vec![Type::new(TypeKind::I32, false)],
                Type::new(
                    TypeKind::Func {
                        parameters: vec![Type::new(TypeKind::I64, false)],
                        return_type: Box::new(Type::new(TypeKind::I64, false)),
                    },
                    false,
                ),
                false,
            ),
        ] {
            assert_eq!(
                parse(source).unwrap(),
                Type::new(
                    TypeKind::Func {
                        parameters,
                        return_type: Box::new(return_type),
                    },
                    nullable
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn nested_function_parameters_and_containers() {
        let inner = Type::new(
            TypeKind::Func {
                parameters: vec![Type::new(TypeKind::I32, false)],
                return_type: Box::new(Type::new(TypeKind::I64, false)),
            },
            false,
        );
        assert_eq!(
            parse("func<func<i32 -> i64> -> boolean>").unwrap(),
            Type::new(
                TypeKind::Func {
                    parameters: vec![inner.clone()],
                    return_type: Box::new(Type::new(TypeKind::Boolean, false)),
                },
                false
            ),
        );
        assert_eq!(
            parse("list<func<i32 -> i64>>").unwrap(),
            Type::list(inner, false)
        );
        assert_eq!(
            parse("func<map<string, i64> -> boolean>").unwrap(),
            Type::new(
                TypeKind::Func {
                    parameters: vec![Type::map(
                        Type::new(TypeKind::String, false),
                        Type::new(TypeKind::I64, false),
                        false,
                    )],
                    return_type: Box::new(Type::new(TypeKind::Boolean, false)),
                },
                false
            ),
        );
    }

    #[test]
    fn multiple_function_parameters_require_parentheses() {
        for source in [
            "func<i32, i64 -> boolean>",
            "func<list<i32>, map<string, i64> -> boolean>",
            "func<func<i32 -> i64>, i32 -> boolean>",
            "list<func<i32, i64 -> boolean>>",
            "func<i32 -> func<i32, i64 -> boolean>>",
        ] {
            assert!(parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn function_parameters_cannot_be_empty() {
        for source in [
            "func<(i32,) -> i64>",
            "func<(i32, ) -> i64>",
            "func<(,i32) -> i64>",
            "func<(i32,,i64) -> boolean>",
            "func<(func<i32 -> i64>,) -> boolean>",
            "func<() -> i64>",
            "func<i32, i64>",
        ] {
            assert!(
                matches!(
                    parse(source),
                    Err(ExtensionTypeError::ParseType(TypeParseError::Syntax { .. })),
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn whitespace_between_tokens() {
        assert_eq!(
            parse(" Map ? < string , List < i32 > > ").unwrap(),
            Type::map(
                Type::new(TypeKind::String, false),
                Type::list(Type::new(TypeKind::I32, false), false),
                true,
            ),
        );
    }

    #[test]
    fn malformed_types_and_trailing_tokens_are_rejected() {
        for source in [
            "",
            "list<i32",
            "i32 i64",
            "list<i32>>",
            "func<i32 -> i64>garbage",
            "func<(i32 -> i64>",
        ] {
            assert!(parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn variations_are_not_supported() {
        for source in ["i32[1]", "Foo?[1]", "u!bar[2]"] {
            assert_eq!(
                parse(source),
                Err(ExtensionTypeError::ParseType(
                    TypeParseError::UnsupportedVariation(source.to_string()),
                )),
            );
        }
    }

    #[test]
    fn parse_multiline_returns_preserve_assignment_order() {
        assert_eq!(
            parse_return_type("P = 10\nS = 2\ndecimal<P, S>").unwrap(),
            ReturnType::Derivation {
                assignments: vec![
                    Assignment {
                        name: "P".into(),
                        value: AssignmentValue::Integer(IntegerParameter::Literal(10))
                    },
                    Assignment {
                        name: "S".into(),
                        value: AssignmentValue::Integer(IntegerParameter::Literal(2))
                    },
                ],
                return_type: Type::new(
                    TypeKind::Decimal {
                        precision: IntegerParameter::Variable("P".into()),
                        scale: IntegerParameter::Variable("S".into()),
                    },
                    false
                ),
            }
        );
    }
    #[test]
    fn parse_conditionals_retain_the_condition_and_both_branches() {
        let condition = BooleanExpr::Compare {
            op: ComparisonOp::Greater,
            left: Box::new(IntegerParameter::Variable("P".into())),
            right: Box::new(IntegerParameter::Literal(38)),
        };
        let expected = IntegerParameter::Conditional {
            condition: Box::new(condition),
            then_value: Box::new(IntegerParameter::Literal(38)),
            else_value: Box::new(IntegerParameter::Variable("P".into())),
        };
        assert_eq!(
            parse_integer_parameter("P > 38 ? 38 : P").unwrap(),
            expected
        );
    }

    #[test]
    fn parse_conditionals_bind_less_tightly_than_arithmetic() {
        let sum = IntegerParameter::BinaryExpression {
            op: BinaryOp::Add,
            left: Box::new(IntegerParameter::Variable("S".into())),
            right: Box::new(IntegerParameter::Literal(1)),
        };
        let expected = IntegerParameter::Conditional {
            condition: Box::new(BooleanExpr::Compare {
                op: ComparisonOp::Greater,
                left: Box::new(IntegerParameter::Variable("P".into())),
                right: Box::new(IntegerParameter::Literal(0)),
            }),
            then_value: Box::new(sum),
            else_value: Box::new(IntegerParameter::Literal(0)),
        };
        assert_eq!(
            parse_integer_parameter("P > 0 ? S + 1 : 0").unwrap(),
            expected
        );
    }

    #[test]
    fn conditional_operands_have_distinct_types() {
        for source in [
            "1 ? 2 : 3",
            "(P + 1) ? 2 : 3",
            "i32 ? 2 : 3",
            "(P > 1) + 1",
            "min(P > 1, 2)",
            "P > 1 ? i32 : 2",
            "P > 1 ? 2 : i32",
            "P > S > 1 ? 2 : 3",
        ] {
            assert!(parse_integer_parameter(source).is_err(), "{source}");
        }
    }

    #[test]
    fn parse_comparisons_bind_less_tightly_than_arithmetic() {
        let sum = IntegerParameter::BinaryExpression {
            op: BinaryOp::Add,
            left: Box::new(IntegerParameter::Variable("P".into())),
            right: Box::new(IntegerParameter::Literal(1)),
        };
        let difference = IntegerParameter::BinaryExpression {
            op: BinaryOp::Subtract,
            left: Box::new(IntegerParameter::Variable("S".into())),
            right: Box::new(IntegerParameter::Literal(1)),
        };
        let expected = BooleanExpr::Compare {
            op: ComparisonOp::Greater,
            left: Box::new(sum),
            right: Box::new(difference),
        };
        let source = "P + 1 > S - 1";
        let tree = parse_tree(source).unwrap();
        assert_eq!(
            TreeConverter { source }
                .boolean_expr(&tree.expr().unwrap())
                .unwrap(),
            expected
        );
    }

    #[test]
    fn parse_nested_conditional_types_leave_both_closing_brackets() {
        let condition = BooleanExpr::Compare {
            op: ComparisonOp::Greater,
            left: Box::new(IntegerParameter::Variable("L".into())),
            right: Box::new(IntegerParameter::Literal(10)),
        };
        let length = IntegerParameter::Conditional {
            condition: Box::new(condition),
            then_value: Box::new(IntegerParameter::Literal(10)),
            else_value: Box::new(IntegerParameter::Variable("L".into())),
        };
        let element = Type::new(TypeKind::VarChar { length }, false);
        let expected = Type::list(element, false);
        assert_eq!(parse("list<varchar<L > 10 ? 10 : L>>").unwrap(), expected);
    }

    #[test]
    fn parse_nullable_types_do_not_start_conditionals() {
        assert_eq!(
            parse("list<any1?>").unwrap(),
            Type::list(Type::new(TypeKind::Variable { id: 1 }, true), false),
        );
        assert_eq!(
            parse("map<string, any?>").unwrap(),
            Type::map(
                Type::new(TypeKind::String, false),
                Type::new(TypeKind::Any, true),
                false,
            ),
        );
    }
    #[test]
    fn malformed_multiline_returns_are_rejected() {
        for source in [
            "P = 1 i32",
            "P = 1\n",
            "P =\ni32",
            "P = 1\nQ =\ni32",
            "P = 1\ni32 garbage",
            "P = 1;\ni32",
            "P = 1\nQ\ni32",
            "P = i32\ndecimal<P, 0>",
        ] {
            assert!(parse_return_type(source).is_err(), "{source}");
        }
    }

    #[test]
    fn parse_return_types_allow_no_assignments() {
        assert_eq!(
            parse_return_type("i32\n").unwrap(),
            ReturnType::Type(Type::new(TypeKind::I32, false)),
        );
    }
    #[test]
    fn calls_retain_function_and_ordered_arguments() {
        assert_eq!(
            parse_integer_parameter("MAX(P, 2)").unwrap(),
            IntegerParameter::Call {
                function: NumericFunction::Max,
                arguments: vec![
                    IntegerParameter::Variable("P".into()),
                    IntegerParameter::Literal(2)
                ],
            }
        );
        for source in [
            "min(max(P - S, 2) + 1, 38)",
            "min(P * 2, 38) / max(S, 1)",
            "P * min(S / 2, 6)",
            "integer_parameter(precision)",
        ] {
            let expression = parse_integer_parameter(source).unwrap();
            assert_eq!(
                parse_integer_parameter(&expression.to_string()).unwrap(),
                expression
            );
        }
        for source in ["max(i32, 2)", "max(any1, 2)", "unknown(P)"] {
            assert!(parse_integer_parameter(source).is_err(), "{source}");
        }
    }

    #[test]
    fn multiplication_and_division_preserve_precedence_and_operand_order() {
        assert_eq!(
            parse_integer_parameter("P + S * 2").unwrap(),
            IntegerParameter::BinaryExpression {
                op: BinaryOp::Add,
                left: Box::new(IntegerParameter::Variable("P".into())),
                right: Box::new(IntegerParameter::BinaryExpression {
                    op: BinaryOp::Multiply,
                    left: Box::new(IntegerParameter::Variable("S".into())),
                    right: Box::new(IntegerParameter::Literal(2)),
                }),
            }
        );
        assert_eq!(
            parse_integer_parameter("P / S * 2").unwrap(),
            IntegerParameter::BinaryExpression {
                op: BinaryOp::Multiply,
                left: Box::new(IntegerParameter::BinaryExpression {
                    op: BinaryOp::Divide,
                    left: Box::new(IntegerParameter::Variable("P".into())),
                    right: Box::new(IntegerParameter::Variable("S".into())),
                }),
                right: Box::new(IntegerParameter::Literal(2)),
            }
        );
    }

    #[test]
    fn multiplication_and_division_reject_invalid_operands() {
        for source in [
            "varchar<P *>",
            "varchar<P />",
            "varchar<P * i32>",
            "varchar<i32 / P>",
        ] {
            assert!(parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn subtraction_preserves_order_and_grouping() {
        for (source, expected) in [
            ("P - S + 1", "P - S + 1"),
            ("P - (S - 1)", "P - (S - 1)"),
            ("P - -1", "P - -1"),
        ] {
            let value = parse_integer_parameter(source).unwrap();
            assert_eq!(value.to_string(), expected);
            assert_eq!(parse_integer_parameter(&value.to_string()).unwrap(), value);
        }
        assert_eq!(
            parse_integer_parameter("P - S").unwrap(),
            IntegerParameter::BinaryExpression {
                op: BinaryOp::Subtract,
                left: Box::new(IntegerParameter::Variable("P".into())),
                right: Box::new(IntegerParameter::Variable("S".into())),
            }
        );
    }

    #[test]
    fn numeric_parameters_have_explicit_integer_nodes() {
        assert_eq!(
            parse("decimal<P, 2>").unwrap(),
            Type::new(
                TypeKind::Decimal {
                    precision: IntegerParameter::Variable("P".into()),
                    scale: IntegerParameter::Literal(2),
                },
                false
            )
        );
        for source in [
            "decimal<any1, S>",
            "decimal<any1 + 1, S>",
            "decimal<P + ANY1, S>",
            "decimal<(Any1) + 1, S>",
            "varchar<i32>",
            "varchar<P?>",
            "varchar<i32 + 1>",
            "varchar<bool>",
            "varchar<bool + 1>",
        ] {
            assert!(parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn addition_keeps_operand_order_and_left_associativity() {
        let expression = parse_integer_parameter("P + S + 1").unwrap();
        assert_eq!(
            expression,
            IntegerParameter::BinaryExpression {
                op: BinaryOp::Add,
                left: Box::new(IntegerParameter::BinaryExpression {
                    op: BinaryOp::Add,
                    left: Box::new(IntegerParameter::Variable("P".into())),
                    right: Box::new(IntegerParameter::Variable("S".into())),
                }),
                right: Box::new(IntegerParameter::Literal(1)),
            }
        );
    }

    #[test]
    fn integer_parameters_cover_the_i64_range() {
        for (source, expected) in [
            ("u!box<0>", 0),
            ("u!box<-2>", -2),
            ("u!box<9223372036854775807>", i64::MAX),
            ("u!box<-9223372036854775808>", i64::MIN),
        ] {
            assert_eq!(
                parse(source),
                Ok(Type::extension_with_params(
                    "box".into(),
                    vec![TypeParameter::Integer(IntegerParameter::Literal(expected))],
                    false
                )),
                "{source}"
            );
        }
        assert_eq!(
            parse("u!box<9223372036854775808>"),
            Err(ExtensionTypeError::ParseType(
                TypeParseError::InvalidInteger("9223372036854775808".to_string())
            ))
        );
    }

    #[test]
    fn parenthesized_types_parse_as_their_contents() {
        for (source, expected) in [
            ("(i32)", "i32"),
            ("list<(i32?)>", "list<i32?>"),
            ("decimal<(10), 2>", "decimal<10, 2>"),
        ] {
            assert_eq!(parse(source), parse(expected), "{source}");
        }
    }

    #[test]
    fn keyword_names_are_normalized() {
        assert_eq!(parse("LiSt<DeCiMaL<P, S>>"), parse("list<decimal<P, S>>"));
    }
    #[test]
    fn numbered_type_variables_are_case_insensitive() {
        for (source, id, nullable) in [("any0", 0, false), ("ANY1", 1, false), ("Any9?", 9, true)] {
            assert_eq!(
                parse(source).unwrap(),
                Type::new(TypeKind::Variable { id }, nullable),
                "{source}"
            );
        }
    }

    #[test]
    fn derivation_expressions_are_not_supported() {
        for source in [
            "decimal<P1 = 2, S>",
            "u!box<unsupported(P, 2)>",
            "decimal<P >= 1 ? P : 1, 0>",
        ] {
            assert_eq!(
                parse(source),
                Err(ExtensionTypeError::ParseType(
                    TypeParseError::UnsupportedNumericExpression(source.to_string())
                )),
            );
        }
    }

    #[test]
    fn unsupported_grammar_features_are_rejected() {
        for source in ["nstruct<a: i32>", "ext.u!point"] {
            assert!(
                matches!(
                    parse(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::UnsupportedSyntax { .. }
                    ))
                ),
                "{source}"
            );
        }
        assert_eq!(
            parse("10"),
            Err(ExtensionTypeError::ParseType(TypeParseError::ExpectedType(
                "10".to_string()
            )))
        );
    }

    #[test]
    fn syntax_errors_report_the_offending_byte() {
        assert!(matches!(
            parse("list<i32)"),
            Err(ExtensionTypeError::ParseType(TypeParseError::Syntax {
                column: 8,
                ..
            }))
        ));
    }
}
