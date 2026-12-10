// SPDX-License-Identifier: Apache-2.0

//! Parse type strings with the ANTLR parser generated from the Substrait type
//! grammar ([`substrait_antlr::substrait_type`]), then convert the parse tree
//! into a [`Type`]. [`TreeConverter`] documents each grammar rule it
//! converts.
//!
//! Integer arithmetic and boolean conditions are retained without evaluation.
//! Unsupported derivations and kind mismatches return [`TypeParseError`].
//! Built-in names, parameter counts and literal ranges are validated during
//! conversion.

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
    TypeParameter, primitive_builtin, validate_integer_parameter,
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
    /// A value lookup requires a bare function argument name.
    #[error("expected a function argument name: {0}")]
    ExpectedArgumentName(String),
    /// A numeric function received the wrong number of arguments.
    #[error("{function} expects {expected} arguments, got {actual}")]
    InvalidArgumentCount {
        /// The called function.
        function: String,
        /// The required argument count.
        expected: usize,
        /// The supplied argument count.
        actual: usize,
    },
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
            Ok(ReturnType {
                assignments,
                return_type,
            })
        }
        _ => converter.expr_as_type(&expr).map(ReturnType::from),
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

/// Converts the parse tree into a [`Type`].
///
/// The `expect`s on child accessors rely on the tree matching the grammar,
/// which [`parse_tree`] guarantees.
struct TreeConverter<'a> {
    source: &'a str,
}

enum ValueExpr {
    Integer(IntegerParameter),
    Boolean(BooleanExpr),
}

impl<'a> TreeConverter<'a> {
    /// Convert an `expr` that must be a type, such as a top-level type or a
    /// function's return type. `10` is rejected here.
    fn expr_as_type(&self, expr: &ExprContextAll<'a>) -> Result<Type, ExtensionTypeError> {
        match expr {
            ExprContextAll::ParenExpressionContext(grouped) => {
                return self
                    .expr_as_type(&grouped.expr().expect("parentheses contain an expression"));
            }
            ExprContextAll::TernaryContext(_) | ExprContextAll::IfExprContext(_)
                if self.is_type_expression(expr)? =>
            {
                return Err(
                    TypeParseError::UnsupportedNumericExpression(self.source.to_string()).into(),
                );
            }
            _ => {}
        }
        match self.expr(expr)? {
            TypeParameter::Type(ty) => Ok(ty),
            TypeParameter::Integer(value) => {
                Err(TypeParseError::ExpectedType(value.to_string()).into())
            }
            TypeParameter::Name(name) => Err(ExtensionTypeError::UnknownTypeName { name }),
        }
    }

    /// Convert an `expr`, which in parameter position is a type, an integer or
    /// a bare name.
    ///
    /// ```text
    /// expr: typeDef | Identifier '?'? | Number | '(' expr ')' | <derivations>
    /// ```
    fn expr(&self, expr: &ExprContextAll<'a>) -> Result<TypeParameter, ExtensionTypeError> {
        match expr {
            ExprContextAll::TypeLiteralContext(literal) => Ok(TypeParameter::Type(
                self.type_def(&literal.typeDef().expect("#TypeLiteral is a typeDef"))?,
            )),
            ExprContextAll::ParameterNameContext(name) => {
                let nullable = name.QMark().is_some();
                let name = self
                    .terminal_text(&name.Identifier().expect("#ParameterName is an Identifier"));
                match primitive_builtin(&name.to_ascii_lowercase()) {
                    Some(kind) => Ok(TypeParameter::Type(Type::new(kind, nullable))),
                    None if !nullable => {
                        CustomType::validate_name(name)?;
                        Ok(TypeParameter::Name(name.to_string()))
                    }
                    None => Err(ExtensionTypeError::UnknownTypeName {
                        name: name.to_string(),
                    }),
                }
            }
            ExprContextAll::ParenExpressionContext(parenthesized) => self.expr(
                &parenthesized
                    .expr()
                    .expect("#ParenExpression wraps an expr"),
            ),
            ExprContextAll::TernaryContext(_) | ExprContextAll::IfExprContext(_)
                if self.is_type_expression(expr)? =>
            {
                Err(TypeParseError::UnsupportedSyntax {
                    construct: "conditional",
                    type_string: self.source.to_string(),
                }
                .into())
            }
            _ => Ok(TypeParameter::Integer(self.integer_expr(expr)?)),
        }
    }

    /// Convert an `expr` that must be a type parameter of a built-in, such as
    /// the element of `list<i32>`.
    fn type_argument(
        &self,
        type_name: &str,
        index: usize,
        expr: &ExprContextAll<'a>,
    ) -> Result<Type, ExtensionTypeError> {
        match self.expr(expr)? {
            TypeParameter::Type(ty) => Ok(ty),
            TypeParameter::Integer(_) => Err(ExtensionTypeError::InvalidParameterKind {
                type_name: type_name.to_string(),
                index,
                expected: "a type",
            }),
            TypeParameter::Name(name) => Err(ExtensionTypeError::UnknownTypeName { name }),
        }
    }

    fn is_type_expression(&self, expr: &ExprContextAll<'a>) -> Result<bool, TypeParseError> {
        match expr {
            ExprContextAll::TypeLiteralContext(_) => Ok(true),
            ExprContextAll::ParameterNameContext(name) => Ok(name.QMark().is_some()),
            ExprContextAll::ParenExpressionContext(grouped) => {
                self.is_type_expression(&grouped.expr().expect("parentheses contain an expression"))
            }
            ExprContextAll::TernaryContext(conditional) => self.is_type_conditional(
                &conditional.ifExpr,
                &conditional.thenExpr,
                &conditional.elseExpr,
            ),
            ExprContextAll::IfExprContext(conditional) => self.is_type_conditional(
                &conditional.ifExpr,
                &conditional.thenExpr,
                &conditional.elseExpr,
            ),
            _ => Ok(false),
        }
    }

    fn is_type_conditional(
        &self,
        condition: &Option<Rc<ExprContextAll<'a>>>,
        then_expr: &Option<Rc<ExprContextAll<'a>>>,
        else_expr: &Option<Rc<ExprContextAll<'a>>>,
    ) -> Result<bool, TypeParseError> {
        self.boolean_expr(condition.as_ref().expect("conditional has a condition"))?;
        let then_is_type =
            self.is_type_expression(then_expr.as_ref().expect("conditional has a true branch"))?;
        let else_is_type =
            self.is_type_expression(else_expr.as_ref().expect("conditional has a false branch"))?;
        Ok(then_is_type && else_is_type)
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
            ExprContextAll::TernaryContext(_) | ExprContextAll::IfExprContext(_)
                if self.is_type_expression(expr)? =>
            {
                Err(TypeParseError::UnsupportedNumericExpression(
                    self.source.to_string(),
                ))
            }
            _ => match self.value_expr(expr)? {
                ValueExpr::Integer(integer) => Ok(AssignmentValue::Integer(integer)),
                ValueExpr::Boolean(_) => Err(TypeParseError::UnsupportedNumericExpression(
                    self.source.to_string(),
                )),
            },
        }
    }

    /// Convert a scalar (integer or boolean) expression in a single pass.
    fn value_expr(&self, expr: &ExprContextAll<'a>) -> Result<ValueExpr, TypeParseError> {
        match expr {
            ExprContextAll::ParenExpressionContext(grouped) => {
                self.value_expr(&grouped.expr().expect("parentheses contain an expression"))
            }
            ExprContextAll::ComparisonContext(_)
            | ExprContextAll::EqualityContext(_)
            | ExprContextAll::AndContext(_)
            | ExprContextAll::OrContext(_)
            | ExprContextAll::NotExprContext(_) => self.boolean_expr(expr).map(ValueExpr::Boolean),
            ExprContextAll::TernaryContext(conditional) => self.value_conditional(
                &conditional.ifExpr,
                &conditional.thenExpr,
                &conditional.elseExpr,
            ),
            ExprContextAll::IfExprContext(conditional) => self.value_conditional(
                &conditional.ifExpr,
                &conditional.thenExpr,
                &conditional.elseExpr,
            ),
            _ => self.integer_expr(expr).map(ValueExpr::Integer),
        }
    }

    /// Convert a conditional expression in a single pass, inferring whether it
    /// produces an integer or boolean from its branches.
    fn value_conditional(
        &self,
        condition: &Option<Rc<ExprContextAll<'a>>>,
        then_value: &Option<Rc<ExprContextAll<'a>>>,
        else_value: &Option<Rc<ExprContextAll<'a>>>,
    ) -> Result<ValueExpr, TypeParseError> {
        let condition =
            self.boolean_expr(condition.as_ref().expect("conditional has a condition"))?;
        let (then_value, else_value) = Self::merge_pair_results(
            self.value_expr(then_value.as_ref().expect("conditional has a true branch")),
            self.value_expr(else_value.as_ref().expect("conditional has a false branch")),
        )?;
        match (then_value, else_value) {
            (ValueExpr::Integer(then_value), ValueExpr::Integer(else_value)) => {
                Ok(ValueExpr::Integer(IntegerParameter::Conditional {
                    condition: Box::new(condition),
                    then_value: Box::new(then_value),
                    else_value: Box::new(else_value),
                }))
            }
            (ValueExpr::Boolean(then_value), ValueExpr::Boolean(else_value)) => {
                Ok(ValueExpr::Boolean(BooleanExpr::Conditional {
                    condition: Box::new(condition),
                    then_value: Box::new(then_value),
                    else_value: Box::new(else_value),
                }))
            }
            _ => Err(TypeParseError::ExpectedInteger(self.source.to_string())),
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
            ExprContextAll::ComparisonContext(_)
            | ExprContextAll::EqualityContext(_)
            | ExprContextAll::AndContext(_)
            | ExprContextAll::OrContext(_)
            | ExprContextAll::NotExprContext(_) => {
                Err(TypeParseError::ExpectedInteger(self.source.to_string()))
            }
            ExprContextAll::TernaryContext(conditional) => self.integer_conditional(
                &conditional.ifExpr,
                &conditional.thenExpr,
                &conditional.elseExpr,
            ),
            ExprContextAll::IfExprContext(conditional) => self.integer_conditional(
                &conditional.ifExpr,
                &conditional.thenExpr,
                &conditional.elseExpr,
            ),
            ExprContextAll::FunctionCallContext(call) => {
                let name = self.terminal_text(&call.Identifier().expect("call has a name"));
                let arguments = call.expr_all();
                if name.eq_ignore_ascii_case("integer_parameter") {
                    if arguments.len() != 1 {
                        return Err(TypeParseError::InvalidArgumentCount {
                            function: name.to_string(),
                            expected: 1,
                            actual: arguments.len(),
                        });
                    }
                    return match arguments[0].as_ref() {
                        ExprContextAll::ParameterNameContext(argument)
                            if argument.QMark().is_none() =>
                        {
                            let name = self.terminal_text(
                                &argument.Identifier().expect("parameter has a name"),
                            );
                            Ok(IntegerParameter::ValueArgumentReference {
                                name: name.to_string(),
                            })
                        }
                        _ => Err(TypeParseError::ExpectedArgumentName(
                            self.source.to_string(),
                        )),
                    };
                }
                let function = match name.to_ascii_lowercase().as_str() {
                    "min" => NumericFunction::Min,
                    "max" => NumericFunction::Max,
                    _ => {
                        return Err(TypeParseError::UnsupportedNumericExpression(
                            self.source.to_string(),
                        ));
                    }
                };
                if arguments.len() != 2 {
                    return Err(TypeParseError::InvalidArgumentCount {
                        function: name.to_string(),
                        expected: 2,
                        actual: arguments.len(),
                    });
                }
                let arguments = arguments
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

    fn merge_pair_results<T>(
        first: Result<T, TypeParseError>,
        second: Result<T, TypeParseError>,
    ) -> Result<(T, T), TypeParseError> {
        match (first, second) {
            (Ok(first), Ok(second)) => Ok((first, second)),
            (Err(unsupported @ TypeParseError::UnsupportedNumericExpression(_)), _)
            | (_, Err(unsupported @ TypeParseError::UnsupportedNumericExpression(_))) => {
                Err(unsupported)
            }
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
    }

    fn integer_conditional(
        &self,
        condition: &Option<Rc<ExprContextAll<'a>>>,
        then_value: &Option<Rc<ExprContextAll<'a>>>,
        else_value: &Option<Rc<ExprContextAll<'a>>>,
    ) -> Result<IntegerParameter, TypeParseError> {
        let condition =
            self.boolean_expr(condition.as_ref().expect("conditional has a condition"))?;
        let (then_value, else_value) = Self::merge_pair_results(
            self.integer_expr(then_value.as_ref().expect("conditional has a true branch")),
            self.integer_expr(else_value.as_ref().expect("conditional has a false branch")),
        )?;
        Ok(IntegerParameter::Conditional {
            condition: Box::new(condition),
            then_value: Box::new(then_value),
            else_value: Box::new(else_value),
        })
    }

    fn boolean_expr(&self, expr: &ExprContextAll<'a>) -> Result<BooleanExpr, TypeParseError> {
        match expr {
            ExprContextAll::ParenExpressionContext(grouped) => {
                self.boolean_expr(&grouped.expr().expect("parentheses contain an expression"))
            }
            ExprContextAll::NotExprContext(negation) => Ok(BooleanExpr::Not(Box::new(
                self.boolean_expr(&negation.expr().expect("negation has an operand"))?,
            ))),
            ExprContextAll::ComparisonContext(binary) => self.comparison(
                &binary.left,
                &binary.right,
                &**binary.op.as_ref().expect("comparison has an operator"),
            ),
            ExprContextAll::EqualityContext(binary) => self.comparison(
                &binary.left,
                &binary.right,
                &**binary.op.as_ref().expect("equality has an operator"),
            ),
            ExprContextAll::AndContext(binary) => {
                let (left, right) = Self::merge_pair_results(
                    self.boolean_expr(binary.left.as_ref().expect("AND has a left operand")),
                    self.boolean_expr(binary.right.as_ref().expect("AND has a right operand")),
                )?;
                Ok(BooleanExpr::And(Box::new(left), Box::new(right)))
            }
            ExprContextAll::OrContext(binary) => {
                let (left, right) = Self::merge_pair_results(
                    self.boolean_expr(binary.left.as_ref().expect("OR has a left operand")),
                    self.boolean_expr(binary.right.as_ref().expect("OR has a right operand")),
                )?;
                Ok(BooleanExpr::Or(Box::new(left), Box::new(right)))
            }
            ExprContextAll::TernaryContext(conditional) => self.boolean_conditional(
                &conditional.ifExpr,
                &conditional.thenExpr,
                &conditional.elseExpr,
            ),
            ExprContextAll::IfExprContext(conditional) => self.boolean_conditional(
                &conditional.ifExpr,
                &conditional.thenExpr,
                &conditional.elseExpr,
            ),
            ExprContextAll::FunctionCallContext(call) => {
                let name = self.terminal_text(&call.Identifier().expect("call has a name"));
                match name.to_ascii_lowercase().as_str() {
                    "min" | "max" | "integer_parameter" => {
                        Err(TypeParseError::ExpectedBoolean(self.source.to_string()))
                    }
                    _ => Err(TypeParseError::UnsupportedNumericExpression(
                        self.source.to_string(),
                    )),
                }
            }
            ExprContextAll::MultilineDefinitionContext(_) => Err(
                TypeParseError::UnsupportedNumericExpression(self.source.to_string()),
            ),
            _ => Err(TypeParseError::ExpectedBoolean(self.source.to_string())),
        }
    }

    fn boolean_conditional(
        &self,
        condition: &Option<Rc<ExprContextAll<'a>>>,
        then_value: &Option<Rc<ExprContextAll<'a>>>,
        else_value: &Option<Rc<ExprContextAll<'a>>>,
    ) -> Result<BooleanExpr, TypeParseError> {
        let condition =
            self.boolean_expr(condition.as_ref().expect("conditional has a condition"))?;
        let (then_value, else_value) = Self::merge_pair_results(
            self.boolean_expr(then_value.as_ref().expect("conditional has a true branch")),
            self.boolean_expr(else_value.as_ref().expect("conditional has a false branch")),
        )?;
        Ok(BooleanExpr::Conditional {
            condition: Box::new(condition),
            then_value: Box::new(then_value),
            else_value: Box::new(else_value),
        })
    }

    fn comparison(
        &self,
        left: &Option<Rc<ExprContextAll<'a>>>,
        right: &Option<Rc<ExprContextAll<'a>>>,
        operator: &impl Token,
    ) -> Result<BooleanExpr, TypeParseError> {
        let op = match self.token_text(operator) {
            "<" => ComparisonOp::Less,
            "<=" => ComparisonOp::LessOrEqual,
            ">" => ComparisonOp::Greater,
            ">=" => ComparisonOp::GreaterOrEqual,
            "=" => ComparisonOp::Equal,
            "!=" => ComparisonOp::NotEqual,
            _ => unreachable!("grammar defines comparison operators"),
        };
        let left_expr = left.as_ref().expect("comparison has a left operand");
        let right_expr = right.as_ref().expect("comparison has a right operand");
        let (left, right) = if matches!(op, ComparisonOp::Equal | ComparisonOp::NotEqual) {
            match Self::merge_pair_results(self.value_expr(left_expr), self.value_expr(right_expr))?
            {
                (ValueExpr::Integer(left), ValueExpr::Integer(right)) => (left, right),
                (ValueExpr::Boolean(_), ValueExpr::Boolean(_)) => {
                    return Err(TypeParseError::UnsupportedNumericExpression(
                        self.source.to_string(),
                    ));
                }
                _ => return Err(TypeParseError::ExpectedInteger(self.source.to_string())),
            }
        } else {
            Self::merge_pair_results(self.integer_expr(left_expr), self.integer_expr(right_expr))?
        };
        Ok(BooleanExpr::Compare {
            op,
            left: Box::new(left),
            right: Box::new(right),
        })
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

    /// Convert a `typeDef`, such as `i32?`, `list<i32>` or `any1`.
    ///
    /// ```text
    /// typeDef: scalarType '?'? | parameterizedType | anyType
    /// ```
    fn type_def(&self, type_def: &TypeDefContextAll<'a>) -> Result<Type, ExtensionTypeError> {
        if let Some(scalar) = type_def.scalarType() {
            let name = self.token_text(&*scalar.start());
            let kind = primitive_builtin(&name.to_ascii_lowercase())
                .expect("scalarType is a built-in type");
            return Ok(Type::new(kind, type_def.QMark().is_some()));
        }
        if let Some(any) = type_def.anyType() {
            return Ok(self.any_type(&any));
        }
        let parameterized = type_def
            .parameterizedType()
            .expect("typeDef is a scalarType, parameterizedType or anyType");
        self.parameterized_type(&parameterized)
    }

    /// Convert an `anyType`, such as `any` or `any1?`. `AnyVar` is always `any`
    /// followed by one digit.
    ///
    /// ```text
    /// anyType: Any '?'? | AnyVar '?'?
    /// ```
    fn any_type(&self, any: &AnyTypeContextAll<'a>) -> Type {
        let nullable = any.QMark().is_some();
        if let Some(variable) = any.AnyVar() {
            let digit = &self.terminal_text(&variable)[3..];
            return Type::new(
                TypeKind::Variable {
                    id: digit.parse().expect("AnyVar ends in a digit"),
                },
                nullable,
            );
        }
        Type::new(TypeKind::Any, nullable)
    }

    /// Convert a `parameterizedType`, which is a keyword builtin such as
    /// `decimal<P, 2>` or `list?<i32>`, a `func<...>`, a `u!name<...>` or an
    /// `nstruct<...>`.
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
            P::StructContext(_) => TypeKind::Struct(self.child_parameters(parameterized, name)?),
            P::FuncContext(ctx) => TypeKind::Func {
                parameters: self.child_parameters(
                    &**ctx.params.as_ref().expect("#func has funcParams"),
                    "func",
                )?,
                return_type: Box::new(
                    self.expr_as_type(ctx.returnType.as_ref().expect("#func has a return type"))?,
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
                let name = self.terminal_text(&ctx.Identifier(0).expect("#userDefined has a name"));
                let parameters = parameterized
                    .get_children()
                    .filter_map(|child| {
                        child
                            .downcast_ref::<ExprContextAll<'a>>()
                            .map(|expr| self.expr(expr))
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

    /// Convert the `index`th `numericParameter` among `node`'s children,
    /// validating literals against `range`.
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
        let value = self.numeric_parameter(
            child
                .downcast_ref::<NumericParameterContextAll<'a>>()
                .unwrap(),
        )?;
        validate_integer_parameter(self.token_text(&*node.start()), index, value, range)
    }

    /// Convert a `numericParameter`, such as decimal's precision and scale.
    ///
    /// ```text
    /// numericParameter: Number | Identifier | expr
    /// ```
    fn numeric_parameter(
        &self,
        parameter: &NumericParameterContextAll<'a>,
    ) -> Result<IntegerParameter, TypeParseError> {
        match parameter {
            NumericParameterContextAll::NumericLiteralContext(literal) => {
                self.integer_value(&literal.Number().expect("#numericLiteral is a Number"))
            }
            NumericParameterContextAll::NumericParameterNameContext(name) => self.integer_name(
                self.terminal_text(
                    &name
                        .Identifier()
                        .expect("#numericParameterName is an Identifier"),
                ),
            ),
            NumericParameterContextAll::NumericExpressionContext(expression) => {
                self.integer_expr(&expression.expr().expect("#numericExpression is an expr"))
            }
            NumericParameterContextAll::Error(_) => {
                unreachable!("parse_tree rejects trees with errors")
            }
        }
    }

    /// Convert the type parameters among `node`'s direct children, in order.
    ///
    /// For `struct<i32, i64>` or the `funcParams` `(i32, i64)` these are
    /// `expr`s. Tokens such as `<`, `,` and `?` are skipped.
    fn child_parameters(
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
            "IF 1 > 0 THEN i32 ELSE i64",
            "IF 1 > 0 THEN (IF 1 > 0 THEN i32 ELSE i64) ELSE i64",
        ] {
            assert!(
                matches!(
                    ReturnType::parse(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::UnsupportedNumericExpression(_)
                    ))
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn nested_type_conditionals_report_unsupported_types() {
        for source in [
            "list<1 > 0 ? i32 : i64>",
            "list<(1 > 0 ? i32 : i64)>",
            "list<IF 1 > 0 THEN i32 ELSE i64>",
        ] {
            let error = ReturnType::parse(source).expect_err("conditional is unsupported");
            assert_eq!(
                error,
                ExtensionTypeError::ParseType(TypeParseError::UnsupportedSyntax {
                    construct: "conditional",
                    type_string: source.to_string(),
                })
            );
            assert_eq!(
                error.to_string(),
                format!("Error parsing type: conditional types are not supported yet: {source}")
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
                    ReturnType::parse(source),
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
            "T = IF 1 > 0 THEN i32 ELSE i64\nlist<T>",
            "T = IF 1 > 0 THEN (IF 1 > 0 THEN i32 ELSE i64) ELSE i64\nlist<T>",
            "is_wide = P > 18\ndecimal<18, 0>",
        ] {
            assert!(
                matches!(
                    ReturnType::parse(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::UnsupportedNumericExpression(_)
                    ))
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn boolean_values_in_integer_assignments_are_errors() {
        for source in [
            "P = (Q = 1) + 1\nvarchar<P>",
            "P = min(Q = 1, 2)\nvarchar<P>",
            "P = Q > 0 ? R = 1 : 2\nvarchar<P>",
            "P = IF Q > 0 THEN R = 1 ELSE 2\nvarchar<P>",
        ] {
            assert!(
                matches!(
                    ReturnType::parse(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::ExpectedInteger(_)
                    ))
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn integer_conditional_assignments_remain_supported() {
        for expression in [
            "P > 0 ? Q : R",
            "IF P > 0 THEN Q ELSE R",
            "P > 0 ? 1 : 2",
            "IF P > 0 THEN 1 ELSE 2",
        ] {
            let source = format!("L = {expression}\nvarchar<L>");
            let parsed = ReturnType::parse(&source).unwrap();
            assert!(matches!(
                parsed.assignments[0].value,
                AssignmentValue::Integer(IntegerParameter::Conditional { .. })
            ));
            assert_eq!(ReturnType::parse(&parsed.to_string()).unwrap(), parsed);
        }
    }

    #[test]
    fn nullable_names_in_numeric_positions_are_errors() {
        for source in ["varchar<P?>", "P = point? + 1\nvarchar<P>"] {
            assert!(
                matches!(
                    ReturnType::parse(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::ExpectedInteger(_)
                    ))
                ),
                "{source}"
            );
        }
    }

    fn parse_type(expr: &str) -> Type {
        Type::parse(expr).expect("parse succeeds")
    }

    fn func(parameters: Vec<Type>, return_type: Type, nullable: bool) -> Type {
        Type::new(
            TypeKind::Func {
                parameters,
                return_type: Box::new(return_type),
            },
            nullable,
        )
    }

    #[test]
    fn test_simple_types() {
        let cases = vec![
            ("i32", Type::new(TypeKind::I32, false)),
            ("i32?", Type::new(TypeKind::I32, true)),
            ("date", Type::new(TypeKind::Date, false)),
            ("interval_year?", Type::new(TypeKind::IntervalYear, true)),
            ("uuid", Type::new(TypeKind::Uuid, false)),
            ("any", Type::new(TypeKind::Any, false)),
        ];

        for (expr, expected) in cases {
            assert_eq!(parse_type(expr), expected, "unexpected parse for {expr}");
        }
    }

    #[test]
    fn test_type_variables() {
        let cases = vec![
            ("any1", Type::new(TypeKind::Variable { id: 1 }, false)),
            ("any2?", Type::new(TypeKind::Variable { id: 2 }, true)),
        ];

        for (expr, expected) in cases {
            assert_eq!(
                parse_type(expr),
                expected,
                "unexpected variable parse for {expr}"
            );
        }
    }

    #[test]
    fn test_user_defined_and_parameters() {
        let cases = [
            (
                "u!geo?<i32?, u!point<i32, i32>>",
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
            ),
            (
                "Map?<i32, string>",
                Type::map(
                    Type::new(TypeKind::I32, false),
                    Type::new(TypeKind::String, false),
                    true,
                ),
            ),
        ];
        for (expr, expected) in cases {
            assert_eq!(parse_type(expr), expected, "unexpected parse for {expr}");
        }
    }

    #[test]
    fn test_function_types() {
        let cases = vec![
            (
                "func<i32 -> i64>",
                func(
                    vec![Type::new(TypeKind::I32, false)],
                    Type::new(TypeKind::I64, false),
                    false,
                ),
            ),
            (
                "FUNC?<any1 -> any2>",
                func(
                    vec![Type::new(TypeKind::Variable { id: 1 }, false)],
                    Type::new(TypeKind::Variable { id: 2 }, false),
                    true,
                ),
            ),
            (
                "func<(i32, list<any1>) -> i64?>",
                func(
                    vec![
                        Type::new(TypeKind::I32, false),
                        Type::list(Type::new(TypeKind::Variable { id: 1 }, false), false),
                    ],
                    Type::new(TypeKind::I64, true),
                    false,
                ),
            ),
            (
                "func<i32 -> func<i64 -> i64>>",
                func(
                    vec![Type::new(TypeKind::I32, false)],
                    func(
                        vec![Type::new(TypeKind::I64, false)],
                        Type::new(TypeKind::I64, false),
                        false,
                    ),
                    false,
                ),
            ),
        ];

        for (expr, expected) in cases {
            assert_eq!(parse_type(expr), expected, "unexpected parse for {expr}");
        }
    }

    #[test]
    fn test_nested_function_parameters_and_containers() {
        let inner = parse_type("func<i32 -> i64>");
        assert_eq!(
            parse_type("func<func<i32 -> i64> -> boolean>"),
            func(vec![inner.clone()], parse_type("boolean"), false)
        );
        assert_eq!(
            parse_type("list<func<i32 -> i64>>"),
            Type::list(inner, false)
        );
    }

    #[test]
    fn test_multiple_function_parameters_require_parentheses() {
        for input in [
            "func<i32, i64 -> boolean>",
            "func<list<i32>, map<string, i64> -> boolean>",
            "func<func<i32 -> i64>, i32 -> boolean>",
            "list<func<i32, i64 -> boolean>>",
            "func<i32 -> func<i32, i64 -> boolean>>",
        ] {
            assert!(Type::parse(input).is_err(), "{input}");
        }
    }

    #[test]
    fn test_single_function_parameter_can_contain_commas() {
        assert_eq!(
            parse_type("func<map<string, i64> -> boolean>"),
            func(
                vec![parse_type("map<string, i64>")],
                parse_type("boolean"),
                false,
            )
        );
    }

    #[test]
    fn test_function_parameters_cannot_be_empty() {
        for input in [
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
                    Type::parse(input),
                    Err(ExtensionTypeError::ParseType(TypeParseError::Syntax { .. }))
                ),
                "{input}"
            );
        }
    }

    #[test]
    fn test_whitespace_between_tokens() {
        assert_eq!(
            parse_type(" Map ? < string , List < i32 > > "),
            Type::map(parse_type("string"), parse_type("List<i32>"), true)
        );
    }

    #[test]
    fn test_malformed_types_and_trailing_tokens() {
        for input in [
            "",
            "list<i32",
            "i32 i64",
            "list<i32>>",
            "func<i32 -> i64>garbage",
            "func<(i32 -> i64>",
        ] {
            assert!(Type::parse(input).is_err(), "{input}");
        }
    }

    #[test]
    fn test_variation_not_supported() {
        let cases = vec!["i32[1]", "Foo?[1]", "u!bar[2]"];

        for expr in cases {
            match Type::parse(expr) {
                Err(ExtensionTypeError::ParseType(TypeParseError::UnsupportedVariation(s))) => {
                    assert_eq!(s, expr)
                }
                other => panic!("expected UnsupportedVariation for {expr}, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_multiline_returns_preserve_assignment_order() {
        let parsed = ReturnType::parse("P = 10\nS = 2\ndecimal<P, S>").unwrap();
        assert_eq!(
            parsed.assignments,
            vec![
                Assignment {
                    name: "P".into(),
                    value: AssignmentValue::Integer(IntegerParameter::Literal(10))
                },
                Assignment {
                    name: "S".into(),
                    value: AssignmentValue::Integer(IntegerParameter::Literal(2))
                },
            ]
        );
        assert_eq!(
            parsed.return_type,
            Type::new(
                TypeKind::Decimal {
                    precision: IntegerParameter::Variable("P".into()),
                    scale: IntegerParameter::Variable("S".into()),
                },
                false,
            )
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
    fn chained_conditionals_follow_the_generated_grammar() {
        let nested = IntegerParameter::Conditional {
            condition: Box::new(BooleanExpr::Compare {
                op: ComparisonOp::Greater,
                left: Box::new(IntegerParameter::Variable("S".into())),
                right: Box::new(IntegerParameter::Literal(0)),
            }),
            then_value: Box::new(IntegerParameter::Literal(2)),
            else_value: Box::new(IntegerParameter::Literal(3)),
        };
        let expected = IntegerParameter::Conditional {
            condition: Box::new(BooleanExpr::Compare {
                op: ComparisonOp::Greater,
                left: Box::new(IntegerParameter::Variable("P".into())),
                right: Box::new(IntegerParameter::Literal(0)),
            }),
            then_value: Box::new(IntegerParameter::Variable("Q".into())),
            else_value: Box::new(nested),
        };
        assert_eq!(
            parse_integer_parameter("P > 0 ? Q : S > 0 ? 2 : 3").unwrap(),
            expected
        );

        assert_eq!(
            parse_integer_parameter(&expected.to_string()).unwrap(),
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
        assert_eq!(
            Type::parse("list<varchar<L > 10 ? 10 : L>>").unwrap(),
            expected
        );
    }

    #[test]
    fn parse_nullable_types_do_not_start_conditionals() {
        assert_eq!(
            Type::parse("list<any1?>").unwrap(),
            Type::list(Type::new(TypeKind::Variable { id: 1 }, true), false)
        );
        assert_eq!(
            Type::parse("map<string, any?>").unwrap(),
            Type::map(
                Type::new(TypeKind::String, false),
                Type::new(TypeKind::Any, true),
                false,
            )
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
            assert!(ReturnType::parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn parse_return_types_allow_no_assignments() {
        let parsed = ReturnType::parse("i32\n").unwrap();
        assert!(parsed.assignments.is_empty());
        assert_eq!(parsed.return_type, Type::new(TypeKind::I32, false));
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
    fn integer_parameter_retains_an_argument_name_instead_of_an_integer_expression() {
        for source in [
            "integer_parameter(precision)",
            "INTEGER_PARAMETER(precision)",
        ] {
            let reference = parse_integer_parameter(source).unwrap();
            assert_eq!(
                reference,
                IntegerParameter::ValueArgumentReference {
                    name: "precision".into(),
                },
            );
            assert!(!reference.is_concrete());
            assert_eq!(reference.to_string(), "integer_parameter(precision)");
            assert_eq!(
                parse_integer_parameter(&reference.to_string()).unwrap(),
                reference
            );
            assert_ne!(reference, parse_integer_parameter("precision").unwrap());
        }

        let source = "min(integer_parameter(precision) + 1, 38)";
        let expression = parse_integer_parameter(source).unwrap();
        assert_eq!(
            parse_integer_parameter(&expression.to_string()).unwrap(),
            expression
        );
    }

    #[test]
    fn integer_parameter_rejects_arguments_that_are_not_bare_names() {
        for source in [
            "integer_parameter(3)",
            "integer_parameter(P + 1)",
            "integer_parameter(min(P, 38))",
            "integer_parameter(precision?)",
            "integer_parameter((precision))",
            "integer_parameter(i32)",
        ] {
            assert_eq!(
                parse_integer_parameter(source),
                Err(TypeParseError::ExpectedArgumentName(source.into())),
                "{source}",
            );
        }
    }

    #[test]
    fn calls_reject_incorrect_argument_counts() {
        for (source, function, expected, actual) in [
            ("min()", "min", 2, 0),
            ("min(P)", "min", 2, 1),
            ("min(P, S, 1)", "min", 2, 3),
            ("max()", "max", 2, 0),
            ("MAX(P)", "MAX", 2, 1),
            ("max(P, S, 1)", "max", 2, 3),
            ("integer_parameter()", "integer_parameter", 1, 0),
            ("integer_parameter(P, S)", "integer_parameter", 1, 2),
            ("min(max(P), 38)", "max", 2, 1),
        ] {
            assert_eq!(
                parse_integer_parameter(source),
                Err(TypeParseError::InvalidArgumentCount {
                    function: function.into(),
                    expected,
                    actual,
                }),
                "{source}"
            );
        }
    }

    #[test]
    fn unknown_calls_remain_unsupported_regardless_of_argument_count() {
        for source in ["unknown()", "unknown(P)", "unknown(P, S, 1)"] {
            assert_eq!(
                parse_integer_parameter(source),
                Err(TypeParseError::UnsupportedNumericExpression(source.into())),
            );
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
            assert!(Type::parse(source).is_err(), "{source}");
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
            Type::parse("decimal<P, 2>").unwrap(),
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
            assert!(Type::parse(source).is_err(), "{source}");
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
                Type::parse(source),
                Ok(Type::extension_with_params(
                    "box".into(),
                    vec![TypeParameter::Integer(IntegerParameter::Literal(expected))],
                    false
                )),
                "{source}"
            );
        }
        assert_eq!(
            Type::parse("u!box<9223372036854775808>"),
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
            assert_eq!(
                Type::parse(source).unwrap(),
                Type::parse(expected).unwrap(),
                "{source}"
            );
        }
    }

    #[test]
    fn keyword_names_are_normalized() {
        assert_eq!(
            Type::parse("LiSt<DeCiMaL<P, S>>").unwrap(),
            Type::parse("list<decimal<P, S>>").unwrap()
        );
    }

    #[test]
    fn numbered_type_variables_are_case_insensitive() {
        for (source, id, nullable) in [("any0", 0, false), ("ANY1", 1, false), ("Any9?", 9, true)] {
            assert_eq!(
                Type::parse(source).unwrap(),
                Type::new(TypeKind::Variable { id }, nullable),
                "{source}"
            );
        }
    }

    #[test]
    fn unsupported_calls_are_rejected() {
        let source = "u!box<unsupported(P, 2)>";
        assert_eq!(
            parse(source),
            Err(ExtensionTypeError::ParseType(
                TypeParseError::UnsupportedNumericExpression(source.to_string())
            )),
        );
    }

    #[test]
    fn boolean_expressions_cannot_be_used_as_integers() {
        for source in [
            "P > S",
            "P > S > 1",
            "(P > S) * 2",
            "(P > 1) + (S > 1)",
            "min(P > S, 1)",
            "P ? i32 : 1",
        ] {
            assert!(parse_integer_parameter(source).is_err(), "{source}");
        }
    }

    #[test]
    fn boolean_operators_preserve_their_operands() {
        for (operator, expected) in [
            ("<", ComparisonOp::Less),
            ("<=", ComparisonOp::LessOrEqual),
            (">", ComparisonOp::Greater),
            (">=", ComparisonOp::GreaterOrEqual),
            ("=", ComparisonOp::Equal),
            ("!=", ComparisonOp::NotEqual),
        ] {
            let source = format!("P {operator} S");
            let tree = parse_tree(&source).unwrap();
            let parsed = TreeConverter { source: &source }
                .boolean_expr(&tree.expr().unwrap())
                .unwrap();
            assert_eq!(
                parsed,
                BooleanExpr::Compare {
                    op: expected,
                    left: Box::new(IntegerParameter::Variable("P".into())),
                    right: Box::new(IntegerParameter::Variable("S".into())),
                }
            );
        }

        let source = "!(P > 1) OR Q = 2 AND S < 3";
        let tree = parse_tree(source).unwrap();
        assert_eq!(
            TreeConverter { source }
                .boolean_expr(&tree.expr().unwrap())
                .unwrap(),
            BooleanExpr::Or(
                Box::new(BooleanExpr::Not(Box::new(BooleanExpr::Compare {
                    op: ComparisonOp::Greater,
                    left: Box::new(IntegerParameter::Variable("P".into())),
                    right: Box::new(IntegerParameter::Literal(1)),
                }))),
                Box::new(BooleanExpr::And(
                    Box::new(BooleanExpr::Compare {
                        op: ComparisonOp::Equal,
                        left: Box::new(IntegerParameter::Variable("Q".into())),
                        right: Box::new(IntegerParameter::Literal(2)),
                    }),
                    Box::new(BooleanExpr::Compare {
                        op: ComparisonOp::Less,
                        left: Box::new(IntegerParameter::Variable("S".into())),
                        right: Box::new(IntegerParameter::Literal(3)),
                    }),
                )),
            )
        );
    }

    #[test]
    fn boolean_equality_is_unsupported_while_mixed_equality_is_rejected() {
        for source in [
            "(P > 1) = (Q > 1) ? 1 : 2",
            "(P > 1) != (Q > 1) ? 1 : 2",
            "(P > 1) = unknown(Q) ? 1 : 2",
        ] {
            assert!(
                matches!(
                    parse_integer_parameter(source),
                    Err(TypeParseError::UnsupportedNumericExpression(_))
                ),
                "{source}"
            );
        }

        for source in [
            "(P > 1) = 2 ? 1 : 2",
            "2 = (P > 1) ? 1 : 2",
            "(P > 1) < (Q > 1) ? 1 : 2",
        ] {
            assert!(
                matches!(
                    parse_integer_parameter(source),
                    Err(TypeParseError::ExpectedInteger(_))
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn deeply_nested_equality_conditionals_parse_without_backtracking() {
        let mut condition = String::from("P > 0");
        for _ in 0..22 {
            condition = format!("({condition} ? 1 : 2) = (P > 0)");
        }
        let source = format!("{condition} ? 1 : 2");
        // ANTLR's generated recursive parser uses large debug stack frames.
        let result = std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || parse_integer_parameter(&source))
            .unwrap()
            .join()
            .unwrap();
        assert!(matches!(result, Err(TypeParseError::ExpectedInteger(_))));
    }

    #[test]
    fn integer_conditional_conditions_must_be_boolean() {
        for source in [
            "1 ? 2 : 3",
            "i32 ? 2 : 3",
            "(P + 1) ? 2 : 3",
            "P ? 2 : 3",
            "P ? P : 1",
        ] {
            assert!(
                matches!(
                    parse_integer_parameter(source),
                    Err(TypeParseError::ExpectedBoolean(_))
                ),
                "{source}"
            );
        }
    }

    #[test]
    fn both_integer_conditional_syntaxes_produce_the_same_nodes() {
        assert_eq!(
            parse_integer_parameter("P > 1 ? 2 : 3").unwrap(),
            parse_integer_parameter("IF P > 1 THEN 2 ELSE 3").unwrap()
        );
    }

    #[test]
    fn grammar_features_without_an_ast_form_are_rejected() {
        for source in ["nstruct<a: i32>", "ext.u!point"] {
            assert!(
                matches!(
                    Type::parse(source),
                    Err(ExtensionTypeError::ParseType(
                        TypeParseError::UnsupportedSyntax { .. }
                    ))
                ),
                "{source}"
            );
        }
        assert_eq!(
            Type::parse("10"),
            Err(ExtensionTypeError::ParseType(TypeParseError::ExpectedType(
                "10".to_string()
            )))
        );
    }

    #[test]
    fn syntax_errors_report_the_offending_byte() {
        assert!(matches!(
            Type::parse("list<i32)"),
            Err(ExtensionTypeError::ParseType(TypeParseError::Syntax {
                column: 8,
                ..
            }))
        ));
    }
}
